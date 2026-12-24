//! The multi-project registry (s31): parsing, validation, path location,
//! resolution and the read-only list view. No env mutation: `registry_path`
//! takes a closure.

use std::path::PathBuf;

use fabricate_core::projects::{self, ProjectEntry, Registry};
use serde_json::json;
use tempfile::tempdir;

fn env_of(vars: Vec<(&'static str, &'static str)>) -> impl Fn(&str) -> Option<String> {
    move |k: &str| {
        vars.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.to_string())
    }
}

fn entry(name: &str, config: &str) -> ProjectEntry {
    ProjectEntry {
        name: name.to_owned(),
        config: PathBuf::from(config),
    }
}

#[test]
fn parse_a_valid_two_project_file() {
    let text = r#"
selected = "beta"

[[projects]]
name = "alpha"
config = "/opt/alpha/fabricate.toml"

[[projects]]
name = "beta"
config = "/opt/beta/fabricate.toml"
"#;
    let reg = projects::parse(text).unwrap();
    assert_eq!(reg.selected, Some("beta".to_owned()));
    assert_eq!(
        reg.projects,
        vec![
            entry("alpha", "/opt/alpha/fabricate.toml"),
            entry("beta", "/opt/beta/fabricate.toml"),
        ]
    );
}

#[test]
fn parse_empty_text_is_an_empty_registry() {
    assert_eq!(projects::parse("").unwrap(), Registry::default());
}

#[test]
fn parse_rejects_bad_files() {
    let dup = r#"
[[projects]]
name = "alpha"
config = "/a/fabricate.toml"
[[projects]]
name = "alpha"
config = "/b/fabricate.toml"
"#;
    let cases = [
        ("duplicate name", dup),
        (
            "uppercase name",
            "name = \"Alpha\"\nconfig = \"/a/fabricate.toml\"\n",
        ),
        (
            "name with a space",
            "name = \"al pha\"\nconfig = \"/a/fabricate.toml\"\n",
        ),
        (
            "empty name",
            "name = \"\"\nconfig = \"/a/fabricate.toml\"\n",
        ),
        (
            "65-char name",
            &format!(
                "name = \"{}\"\nconfig = \"/a/fabricate.toml\"\n",
                "a".repeat(65)
            ),
        ),
        (
            "relative config",
            "name = \"alpha\"\nconfig = \"rel/fabricate.toml\"\n",
        ),
        ("empty config", "name = \"alpha\"\nconfig = \"\"\n"),
        ("unknown top-level key", "foo = 1\n"),
        (
            "unknown project key",
            "name = \"alpha\"\nconfig = \"/a/fabricate.toml\"\nextra = \"x\"\n",
        ),
        (
            "selected naming nothing",
            "selected = \"gamma\"\nname = \"alpha\"\nconfig = \"/a/fabricate.toml\"\n",
        ),
    ];
    for (label, text) in cases {
        let err = projects::parse(text).unwrap_err();
        assert!(!err.is_empty(), "{label}: empty error");
        eprintln!("{label}: {err}");
    }
}

#[test]
fn load_missing_file_is_an_empty_registry() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("projects.toml");
    assert_eq!(projects::load(&path).unwrap(), Registry::default());
}

#[test]
fn load_garbage_names_the_path() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("projects.toml");
    std::fs::write(&path, "not toml [[[").unwrap();
    let err = projects::load(&path).unwrap_err();
    assert!(
        err.contains(path.to_str().unwrap()),
        "error {err:?} must name the path"
    );
}

#[test]
fn registry_path_prefers_fabricate_projects() {
    let env = env_of(vec![
        ("FABRICATE_PROJECTS", "/custom/p.toml"),
        ("XDG_CONFIG_HOME", "/xdg"),
        ("HOME", "/home"),
    ]);
    assert_eq!(
        projects::registry_path(&env).unwrap(),
        PathBuf::from("/custom/p.toml")
    );
}

#[test]
fn registry_path_uses_xdg_when_set() {
    let env = env_of(vec![("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home")]);
    assert_eq!(
        projects::registry_path(&env).unwrap(),
        PathBuf::from("/xdg/fabricate/projects.toml")
    );
}

#[test]
fn registry_path_falls_back_to_home() {
    let env = env_of(vec![("HOME", "/home")]);
    assert_eq!(
        projects::registry_path(&env).unwrap(),
        PathBuf::from("/home/.config/fabricate/projects.toml")
    );
}

#[test]
fn registry_path_ignores_relative_xdg() {
    let env = env_of(vec![("XDG_CONFIG_HOME", "xdg"), ("HOME", "/home")]);
    assert_eq!(
        projects::registry_path(&env).unwrap(),
        PathBuf::from("/home/.config/fabricate/projects.toml")
    );
}

#[test]
fn registry_path_with_nothing_set_is_an_error() {
    let env = env_of(vec![]);
    assert!(projects::registry_path(&env).is_err());
}

#[test]
fn resolve_picks_the_named_or_selected_project() {
    let reg = Registry {
        selected: Some("beta".to_owned()),
        projects: vec![
            entry("alpha", "/opt/alpha/fabricate.toml"),
            entry("beta", "/opt/beta/fabricate.toml"),
        ],
    };
    assert_eq!(
        projects::resolve(&reg, Some("alpha")).unwrap(),
        PathBuf::from("/opt/alpha/fabricate.toml")
    );
    assert_eq!(
        projects::resolve(&reg, None).unwrap(),
        PathBuf::from("/opt/beta/fabricate.toml")
    );
    let none = Registry {
        selected: None,
        projects: reg.projects.clone(),
    };
    assert!(projects::resolve(&none, None).is_err());
    let err = projects::resolve(&reg, Some("gamma")).unwrap_err();
    assert!(err.contains("gamma"), "error {err:?} must name the project");
}

#[test]
fn resolve_checked_distinguishes_unknown_from_other() {
    let reg = Registry {
        selected: Some("beta".to_owned()),
        projects: vec![
            entry("alpha", "/opt/alpha/fabricate.toml"),
            entry("beta", "/opt/beta/fabricate.toml"),
        ],
    };
    assert_eq!(
        projects::resolve_checked(&reg, Some("alpha")).unwrap(),
        PathBuf::from("/opt/alpha/fabricate.toml")
    );
    assert_eq!(
        projects::resolve_checked(&reg, None).unwrap(),
        PathBuf::from("/opt/beta/fabricate.toml")
    );
    let err = projects::resolve_checked(&reg, Some("gamma")).unwrap_err();
    assert!(
        matches!(&err, projects::ResolveError::Unknown(m) if m.contains("gamma")),
        "an unregistered name is Unknown: {err:?}"
    );
    let none = Registry {
        selected: None,
        projects: reg.projects.clone(),
    };
    assert!(
        matches!(
            projects::resolve_checked(&none, None).unwrap_err(),
            projects::ResolveError::Unknown(_)
        ),
        "no selection is Unknown"
    );
    // `resolve` stays a thin wrapper with the same messages.
    assert_eq!(
        projects::resolve(&reg, Some("gamma")).unwrap_err(),
        "unknown project gamma"
    );
}

#[test]
fn list_projects_reports_shape_and_existence() {
    let dir = tempdir().unwrap();
    let real = dir.path().join("alpha/fabricate.toml");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, "[]\n").unwrap();
    let ghost = dir.path().join("beta/fabricate.toml");
    let path = dir.path().join("projects.toml");
    std::fs::write(
        &path,
        format!(
            "selected = \"alpha\"\n\n[[projects]]\nname = \"alpha\"\nconfig = \"{}\"\n\n[[projects]]\nname = \"beta\"\nconfig = \"{}\"\n",
            real.display(),
            ghost.display()
        ),
    )
    .unwrap();

    let v = projects::list_projects(&path).unwrap();
    assert_eq!(v["registry"], path.to_string_lossy().into_owned());
    assert_eq!(v["selected"], json!("alpha"));
    assert_eq!(v["counts"]["total"], json!(2));
    assert_eq!(v["projects"][0]["name"], json!("alpha"));
    assert_eq!(
        v["projects"][0]["config"],
        real.to_string_lossy().into_owned()
    );
    assert_eq!(v["projects"][0]["selected"], json!(true));
    assert_eq!(v["projects"][0]["exists"], json!(true));
    assert_eq!(v["projects"][1]["name"], json!("beta"));
    assert_eq!(v["projects"][1]["selected"], json!(false));
    assert_eq!(v["projects"][1]["exists"], json!(false));
}

#[test]
fn list_projects_on_a_missing_registry_is_empty() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("projects.toml");
    let v = projects::list_projects(&path).unwrap();
    assert_eq!(v["registry"], path.to_string_lossy().into_owned());
    assert_eq!(v["selected"], json!(null));
    assert_eq!(v["projects"], json!([]));
    assert_eq!(v["counts"]["total"], json!(0));
}

// ---- registry edits (s31a2) ----

const BASE_CONFIG: &str = "[factory]\nname = \"demo\"\nstate_root = \"state\"\n";

/// A minimal valid `fabricate.toml` for a project named `name`.
fn project_config(dir: &std::path::Path, name: &str) -> PathBuf {
    let p = dir.join(name).join("fabricate.toml");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, BASE_CONFIG).unwrap();
    p
}

fn registry_file(dir: &std::path::Path) -> PathBuf {
    dir.join("projects.toml")
}

fn no_tmp_files(dir: &std::path::Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let n = e.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!n.ends_with(".tmp"), "temp file left behind: {n}");
    }
}

#[test]
fn add_creates_a_missing_registry_and_selects_the_first_project() {
    let dir = tempdir().unwrap();
    let cfg = project_config(dir.path(), "alpha");
    let reg = dir.path().join("nested/deep/projects.toml");
    let v = projects::add_project(&reg, "alpha", &cfg, false).unwrap();
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["action"], json!("added"));
    assert_eq!(v["project"]["name"], json!("alpha"));
    assert_eq!(v["project"]["config"], cfg.to_string_lossy().into_owned());
    assert_eq!(v["selected"], json!("alpha"));
    assert_eq!(v["dry_run"], json!(false));
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(loaded.selected, Some("alpha".to_owned()));
    assert_eq!(loaded.projects, vec![entry("alpha", cfg.to_str().unwrap())]);
    no_tmp_files(reg.parent().unwrap());
}

#[test]
fn add_a_second_project_keeps_the_selected_one() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    let v = projects::add_project(&reg, "beta", &b, false).unwrap();
    assert_eq!(v["selected"], json!("alpha"));
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(loaded.selected, Some("alpha".to_owned()));
    assert_eq!(loaded.projects.len(), 2);
}

#[test]
fn add_and_remove_keep_a_leading_comment() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    let c = project_config(dir.path(), "gamma");
    std::fs::write(
        &reg,
        format!(
            "# keep me\n\n\
             [[projects]]\nname = \"alpha\"\nconfig = \"{a}\"\n\n\
             [[projects]]\nname = \"beta\"\nconfig = \"{b}\"\n",
            a = a.display(),
            b = b.display()
        ),
    )
    .unwrap();
    projects::add_project(&reg, "gamma", &c, false).unwrap();
    let text = std::fs::read_to_string(&reg).unwrap();
    assert!(
        text.starts_with("# keep me\n"),
        "comment lost after add: {text}"
    );
    projects::remove_project(&reg, "beta", false).unwrap();
    let text = std::fs::read_to_string(&reg).unwrap();
    assert!(
        text.starts_with("# keep me\n"),
        "comment lost after remove: {text}"
    );
    assert!(!text.contains("beta"));
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(
        loaded.projects,
        vec![
            entry("alpha", a.to_str().unwrap()),
            entry("gamma", c.to_str().unwrap()),
        ]
    );
}

#[test]
fn add_dry_run_writes_nothing() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    let v = projects::add_project(&reg, "alpha", &a, true).unwrap();
    assert_eq!(v["dry_run"], json!(true));
    assert_eq!(v["selected"], json!("alpha"));
    assert!(!reg.exists(), "dry run must not create the registry");

    std::fs::write(
        &reg,
        format!(
            "[[projects]]\nname = \"alpha\"\nconfig = \"{}\"\n",
            a.display()
        ),
    )
    .unwrap();
    let before = std::fs::read(&reg).unwrap();
    projects::add_project(&reg, "beta", &b, true).unwrap();
    assert_eq!(std::fs::read(&reg).unwrap(), before);
    no_tmp_files(dir.path());
}

#[test]
fn add_duplicate_name_is_refused_and_the_file_is_unchanged() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    let before = std::fs::read(&reg).unwrap();
    let err = projects::add_project(&reg, "alpha", &a, false).unwrap_err();
    assert!(err.contains("alpha already exists"), "{err}");
    assert_eq!(std::fs::read(&reg).unwrap(), before);
}

#[test]
fn add_with_an_invalid_name_is_refused() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let long = "a".repeat(65);
    for name in ["Alpha", "al pha", "", long.as_str()] {
        let err = projects::add_project(&reg, name, &a, false).unwrap_err();
        assert!(!err.is_empty(), "{name:?}");
        eprintln!("{name:?}: {err}");
    }
    assert!(!reg.exists());
}

#[test]
fn add_with_a_relative_config_is_refused() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let err = projects::add_project(
        &reg,
        "alpha",
        std::path::Path::new("rel/fabricate.toml"),
        false,
    )
    .unwrap_err();
    assert!(err.contains("alpha"), "{err}");
    eprintln!("{err}");
    assert!(!reg.exists());
}

#[test]
fn add_with_a_missing_or_invalid_config_is_refused_and_writes_nothing() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let ghost = dir.path().join("ghost/fabricate.toml");
    let err = projects::add_project(&reg, "alpha", &ghost, false).unwrap_err();
    assert!(err.contains("config cannot be loaded"), "{err}");

    let bad = dir.path().join("bad/fabricate.toml");
    std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
    std::fs::write(&bad, "not a fabricate config\n").unwrap();
    let err = projects::add_project(&reg, "alpha", &bad, false).unwrap_err();
    assert!(err.contains("config cannot be loaded"), "{err}");
    assert!(!reg.exists());
}

#[test]
fn add_leaves_no_temp_file_in_the_registry_dir() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    no_tmp_files(dir.path());
}

#[test]
fn remove_deletes_only_that_entry_and_keeps_the_rest() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    let c = project_config(dir.path(), "gamma");
    std::fs::write(
        &reg,
        format!(
            "# top\n\
             [[projects]]\n# alpha comment\nname = \"alpha\"\nconfig = \"{a}\"\n\n\
             [[projects]]\nname = \"beta\"\nconfig = \"{b}\"\n\n\
             [[projects]]\nname = \"gamma\"\nconfig = \"{c}\"\n",
            a = a.display(),
            b = b.display(),
            c = c.display()
        ),
    )
    .unwrap();
    let v = projects::remove_project(&reg, "beta", false).unwrap();
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["action"], json!("removed"));
    assert_eq!(v["project"]["name"], json!("beta"));
    assert_eq!(v["project"]["config"], b.to_string_lossy().into_owned());
    assert_eq!(v["selected"], json!(null));
    assert_eq!(v["dry_run"], json!(false));
    let text = std::fs::read_to_string(&reg).unwrap();
    assert!(text.starts_with("# top\n"));
    assert!(text.contains("# alpha comment"));
    assert!(!text.contains("beta"));
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(
        loaded.projects,
        vec![
            entry("alpha", a.to_str().unwrap()),
            entry("gamma", c.to_str().unwrap())
        ]
    );
}

#[test]
fn remove_the_selected_project_clears_selected() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    let v = projects::remove_project(&reg, "alpha", false).unwrap();
    assert_eq!(v["selected"], json!(null));
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(loaded.selected, None);
}

#[test]
fn remove_unknown_project_is_refused() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    let before = std::fs::read(&reg).unwrap();
    let err = projects::remove_project(&reg, "gamma", false).unwrap_err();
    assert!(err.contains("unknown project gamma"), "{err}");
    assert_eq!(std::fs::read(&reg).unwrap(), before);
}

#[test]
fn remove_dry_run_leaves_the_file() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    let before = std::fs::read(&reg).unwrap();
    let v = projects::remove_project(&reg, "alpha", true).unwrap();
    assert_eq!(v["dry_run"], json!(true));
    assert_eq!(v["selected"], json!(null));
    assert_eq!(std::fs::read(&reg).unwrap(), before);
    no_tmp_files(dir.path());
}

#[test]
fn use_sets_the_selected_project() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    let v = projects::use_project(&reg, "beta", false).unwrap();
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["action"], json!("selected"));
    assert_eq!(v["project"]["name"], json!("beta"));
    assert_eq!(v["project"]["config"], b.to_string_lossy().into_owned());
    assert_eq!(v["selected"], json!("beta"));
    assert_eq!(v["dry_run"], json!(false));
    let loaded = projects::load(&reg).unwrap();
    assert_eq!(loaded.selected, Some("beta".to_owned()));
}

#[test]
fn use_unknown_project_is_refused() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    let before = std::fs::read(&reg).unwrap();
    let err = projects::use_project(&reg, "gamma", false).unwrap_err();
    assert!(err.contains("unknown project gamma"), "{err}");
    assert_eq!(std::fs::read(&reg).unwrap(), before);
}

#[test]
fn use_dry_run_leaves_the_file() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    let before = std::fs::read(&reg).unwrap();
    let v = projects::use_project(&reg, "beta", true).unwrap();
    assert_eq!(v["dry_run"], json!(true));
    assert_eq!(v["selected"], json!("beta"));
    assert_eq!(std::fs::read(&reg).unwrap(), before);
    no_tmp_files(dir.path());
}

#[test]
fn list_projects_reflects_add_use_and_remove() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    projects::use_project(&reg, "beta", false).unwrap();
    projects::remove_project(&reg, "alpha", false).unwrap();
    let v = projects::list_projects(&reg).unwrap();
    assert_eq!(v["selected"], json!("beta"));
    assert_eq!(v["counts"]["total"], json!(1));
    assert_eq!(v["projects"][0]["name"], json!("beta"));
    assert_eq!(v["projects"][0]["selected"], json!(true));
    assert_eq!(v["projects"][0]["exists"], json!(true));
}

// ---- registry audit events + config canonicalization (s32a) ----

/// The events currently in the project's own inbox (state_root = "state"
/// next to its fabricate.toml), read without creating anything.
fn project_events(cfg: &std::path::Path) -> Vec<fabricate_core::event::Event> {
    let events_dir = cfg
        .parent()
        .unwrap()
        .join("state")
        .join("inbox")
        .join("events");
    let Ok(rd) = std::fs::read_dir(&events_dir) else {
        return Vec::new();
    };
    let mut events: Vec<fabricate_core::event::Event> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            serde_json::from_str(&text).ok()
        })
        .collect();
    events.sort_by(|a, b| a.id.cmp(&b.id));
    events
}

fn canonical(p: &std::path::Path) -> String {
    std::fs::canonicalize(p)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn add_canonicalizes_a_dotdot_config_path() {
    let dir = tempdir().unwrap();
    let real = project_config(dir.path(), "alpha");
    let dotted = real.parent().unwrap().join("../alpha/fabricate.toml");
    let v = projects::add_project(&registry_file(dir.path()), "alpha", &dotted, false).unwrap();
    assert_eq!(v["project"]["config"], canonical(&real));
    let loaded = projects::load(&registry_file(dir.path())).unwrap();
    assert_eq!(
        loaded.projects[0].config,
        std::fs::canonicalize(&real).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn add_via_a_symlink_stores_the_real_target() {
    let dir = tempdir().unwrap();
    let real = project_config(dir.path(), "alpha");
    let link = dir.path().join("alpha-link.toml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let v = projects::add_project(&registry_file(dir.path()), "alpha", &link, false).unwrap();
    assert_eq!(v["project"]["config"], canonical(&real));
    let loaded = projects::load(&registry_file(dir.path())).unwrap();
    assert_eq!(
        loaded.projects[0].config,
        std::fs::canonicalize(&real).unwrap()
    );
}

/// Assert that `events` (id order) ends with one `projects.changed`
/// event of the expected shape; `count` is the exact inbox size.
fn assert_last_projects_changed(
    events: &[fabricate_core::event::Event],
    count: usize,
    action: &str,
    name: &str,
    config: &str,
    selected: serde_json::Value,
    previous_selected: serde_json::Value,
) {
    assert_eq!(events.len(), count, "exactly {count} events");
    for e in events {
        assert_eq!(e.kind, "projects.changed");
        assert_eq!(e.source, "projects");
    }
    let last = &events[count - 1];
    assert_eq!(last.payload["action"], json!(action));
    assert_eq!(last.payload["name"], json!(name));
    assert_eq!(last.payload["config"], json!(config));
    assert_eq!(last.payload["selected"], selected);
    assert_eq!(last.payload["previous_selected"], previous_selected);
}

#[test]
fn add_use_and_remove_each_emit_one_projects_changed_event() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");

    let v = projects::add_project(&reg, "alpha", &a, false).unwrap();
    assert!(v.get("audit_error").is_none(), "{v}");
    assert_last_projects_changed(
        &project_events(&a),
        1,
        "added",
        "alpha",
        &canonical(&a),
        json!("alpha"),
        json!(null),
    );

    projects::add_project(&reg, "beta", &b, false).unwrap();
    assert_last_projects_changed(
        &project_events(&b),
        1,
        "added",
        "beta",
        &canonical(&b),
        json!("alpha"),
        json!("alpha"),
    );
    assert_eq!(
        project_events(&a).len(),
        1,
        "adding beta leaves alpha's inbox alone"
    );

    let v = projects::use_project(&reg, "beta", false).unwrap();
    assert!(v.get("audit_error").is_none(), "{v}");
    assert_last_projects_changed(
        &project_events(&b),
        2,
        "selected",
        "beta",
        &canonical(&b),
        json!("beta"),
        json!("alpha"),
    );
    assert_eq!(
        project_events(&a).len(),
        1,
        "the other project is untouched"
    );

    let v = projects::remove_project(&reg, "beta", false).unwrap();
    assert!(v.get("audit_error").is_none(), "{v}");
    assert_last_projects_changed(
        &project_events(&b),
        3,
        "removed",
        "beta",
        &canonical(&b),
        json!(null),
        json!("beta"),
    );
    assert_eq!(
        project_events(&a).len(),
        1,
        "the other project is untouched"
    );
}

#[test]
fn dry_run_and_a_noop_use_emit_no_events() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");

    let v = projects::add_project(&reg, "alpha", &a, true).unwrap();
    assert!(v.get("audit_error").is_none(), "{v}");
    assert!(project_events(&a).is_empty(), "dry run emits nothing");
    assert!(!a.parent().unwrap().join("state").exists());

    projects::add_project(&reg, "alpha", &a, false).unwrap();
    let before = project_events(&a);
    assert_eq!(before.len(), 1);
    let v = projects::use_project(&reg, "alpha", false).unwrap();
    assert!(v.get("audit_error").is_none(), "{v}");
    assert_eq!(
        project_events(&a),
        before,
        "using the already-selected project emits nothing"
    );
}

#[test]
fn remove_with_a_deleted_config_succeeds_with_an_audit_error() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    std::fs::remove_file(&a).unwrap();
    let v = projects::remove_project(&reg, "alpha", false).unwrap();
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["action"], json!("removed"));
    assert!(v.get("audit_error").is_some(), "audit_error: {v}");
    let loaded = projects::load(&reg).unwrap();
    assert!(loaded.projects.is_empty());
}

#[test]
fn a_refused_add_emits_no_event() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let err = projects::add_project(&reg, "Alpha", &a, false).unwrap_err();
    assert!(!err.is_empty());
    assert!(!a.parent().unwrap().join("state").exists());
    assert!(project_events(&a).is_empty());
}

// ---- portfolio status (s37a) ----

/// A registry with two projects: `alpha` healthy, `beta`'s config deleted
/// after registering.
fn two_projects_one_broken(dir: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
    let reg = registry_file(dir);
    let a = project_config(dir, "alpha");
    let b = project_config(dir, "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    std::fs::remove_file(&b).unwrap();
    (reg, a, b)
}

#[test]
fn list_projects_status_adds_a_status_per_project() {
    let dir = tempdir().unwrap();
    let (reg, a, b) = two_projects_one_broken(dir.path());
    let v = projects::list_projects_status(&reg).unwrap();
    assert_eq!(v["counts"]["total"], json!(2));

    let alpha = &v["projects"][0];
    assert_eq!(alpha["name"], json!("alpha"));
    assert_eq!(alpha["config"], a.to_string_lossy().into_owned());
    assert!(
        alpha.get("selected").is_some(),
        "existing fields kept: {alpha}"
    );
    assert!(
        alpha.get("exists").is_some(),
        "existing fields kept: {alpha}"
    );
    assert_eq!(alpha["status"]["factory"], json!("demo"));
    assert!(
        alpha.get("error").is_none(),
        "healthy entry has no error: {alpha}"
    );

    let beta = &v["projects"][1];
    assert_eq!(beta["name"], json!("beta"));
    assert_eq!(beta["config"], b.to_string_lossy().into_owned());
    assert!(beta["status"].is_null(), "{beta}");
    assert_eq!(
        beta["error"]["reason"],
        json!(projects::REASON_CONFIG_UNLOADABLE)
    );
    assert!(
        !beta["error"]["message"].as_str().unwrap_or("").is_empty(),
        "non-empty message: {beta}"
    );
}

#[test]
fn list_projects_status_on_a_missing_registry_is_empty() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("projects.toml");
    let v = projects::list_projects_status(&path).unwrap();
    assert_eq!(v["projects"], json!([]));
    assert_eq!(v["counts"]["total"], json!(0));
}

#[test]
fn render_status_table_renders_one_line_per_project() {
    let dir = tempdir().unwrap();
    let (reg, _a, _b) = two_projects_one_broken(dir.path());
    let v = projects::list_projects_status(&reg).unwrap();
    let text = projects::render_status_table(&v);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "header + one line per project:\n{text}");

    // The header names the columns in order.
    let header = lines[0];
    let mut pos = 0;
    for col in [
        "SELECTED",
        "NAME",
        "OPEN",
        "IN_PROGRESS",
        "ATTENTION",
        "OVERDUE",
        "COVERAGE",
        "STAGES",
    ] {
        let i = header[pos..]
            .find(col)
            .unwrap_or_else(|| panic!("header missing {col}: {header}"));
        pos += i + col.len();
    }

    let beta_line = lines
        .iter()
        .find(|l| l.contains("beta"))
        .expect("a line per project");
    assert!(
        beta_line.contains("error: config_unloadable"),
        "{beta_line}"
    );
    for l in lines {
        assert!(!l.ends_with(' '), "no trailing spaces: {l:?}");
    }
    assert!(text.ends_with('\n'), "ends with a newline");
}

#[test]
fn render_status_table_with_no_projects() {
    let v = json!({
        "registry": "/x/projects.toml",
        "selected": null,
        "projects": [],
        "counts": { "total": 0 }
    });
    assert_eq!(
        projects::render_status_table(&v),
        "no projects registered\n"
    );
}

// ---- portfolio status is read-only (s37d) ----

/// A registry naming one project whose state_root does not exist.
fn project_without_state(dir: &std::path::Path) -> (PathBuf, PathBuf, std::path::PathBuf) {
    let reg = registry_file(dir);
    let a = project_config(dir, "alpha");
    std::fs::write(
        &reg,
        format!(
            "[[projects]]\nname = \"alpha\"\nconfig = \"{}\"\n",
            a.display()
        ),
    )
    .unwrap();
    let state = a.parent().unwrap().join("state");
    assert!(!state.exists(), "precondition: state_root absent");
    (reg, a, state)
}

fn dir_names(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn list_projects_status_does_not_create_a_missing_state_root() {
    let dir = tempdir().unwrap();
    let (reg, a, state) = project_without_state(dir.path());
    let parent = a.parent().unwrap();
    let before = dir_names(parent);
    let v = projects::list_projects_status(&reg).unwrap();
    let alpha = &v["projects"][0];
    assert!(!alpha["status"].is_null(), "status: {alpha}");
    assert_eq!(alpha["status"]["tickets"]["total"], json!(0));
    assert!(!state.exists(), "status must not create state_root");
    assert_eq!(dir_names(parent), before, "the project dir is unchanged");
}

#[test]
fn project_status_does_not_create_a_missing_state_root() {
    let dir = tempdir().unwrap();
    let (_reg, a, state) = project_without_state(dir.path());
    let cfg = fabricate_core::config::Config::load_resolved(&a).unwrap();
    let v = fabricate_core::project_view::project_status(&cfg).unwrap();
    assert_eq!(v["tickets"]["total"], json!(0));
    assert!(!state.exists(), "project_status must not create state_root");
}

// ---- distinct status_failed reason (s38a) ----

#[test]
fn reason_status_failed_is_the_distinct_reason() {
    assert_eq!(projects::REASON_STATUS_FAILED, "status_failed");
}

#[test]
fn list_projects_status_keeps_config_unloadable_for_a_missing_config() {
    let dir = tempdir().unwrap();
    let (reg, _a, b) = two_projects_one_broken(dir.path());
    let v = projects::list_projects_status(&reg).unwrap();
    let beta = &v["projects"][1];
    assert_eq!(beta["name"], json!("beta"));
    assert_eq!(beta["config"], b.to_string_lossy().into_owned());
    assert!(beta["status"].is_null(), "{beta}");
    assert_eq!(
        beta["error"]["reason"],
        json!(projects::REASON_CONFIG_UNLOADABLE)
    );
    assert_eq!(beta["error"]["reason"], json!("config_unloadable"));
    assert!(
        !beta["error"]["message"].as_str().unwrap_or("").is_empty(),
        "non-empty message: {beta}"
    );
}

#[test]
fn list_projects_status_reports_status_failed_when_the_summary_fails() {
    let dir = tempdir().unwrap();
    let reg = registry_file(dir.path());
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");
    projects::add_project(&reg, "alpha", &a, false).unwrap();
    projects::add_project(&reg, "beta", &b, false).unwrap();
    // Break beta's summary: make the ticket lane a regular file.
    let tickets = b
        .parent()
        .unwrap()
        .join("state")
        .join("state")
        .join("tickets");
    std::fs::create_dir_all(tickets.parent().unwrap()).unwrap();
    std::fs::write(&tickets, "not a directory\n").unwrap();

    // The config itself still loads.
    fabricate_core::config::Config::load_resolved(&b).unwrap();

    let v = projects::list_projects_status(&reg).unwrap();
    let alpha = &v["projects"][0];
    assert_eq!(alpha["name"], json!("alpha"));
    assert!(!alpha["status"].is_null(), "{alpha}");
    assert!(
        alpha.get("error").is_none(),
        "healthy entry has no error: {alpha}"
    );

    let beta = &v["projects"][1];
    assert_eq!(beta["name"], json!("beta"));
    assert!(beta["status"].is_null(), "{beta}");
    assert_eq!(
        beta["error"]["reason"],
        json!(projects::REASON_STATUS_FAILED)
    );
    assert_eq!(beta["error"]["reason"], json!("status_failed"));
    assert!(
        !beta["error"]["message"].as_str().unwrap_or("").is_empty(),
        "non-empty message: {beta}"
    );

    let text = projects::render_status_table(&v);
    assert!(text.contains("error: status_failed"), "{text}");
}

// ---- status table: merge train column (GH-48) ----

#[test]
fn render_status_table_shows_the_merge_train_column() {
    let v = json!({
        "registry": "/x/projects.toml",
        "selected": "alpha",
        "projects": [
            {
                "name": "alpha",
                "config": "/x/alpha/fabricate.toml",
                "selected": true,
                "exists": true,
                "status": {
                    "factory": "demo",
                    "tickets": { "open": 3, "in_progress": 1 },
                    "attention": 0,
                    "overdue": [],
                    "coverage_percent": 87,
                    "stages": { "plan": 1, "code": 2 },
                    "merge_train": {
                        "queued": 2,
                        "head": "GH-12",
                        "deploy_ok": true
                    }
                }
            }
        ],
        "counts": { "total": 1 }
    });
    let text = projects::render_status_table(&v);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "header + one line per project:\n{text}");

    // The header names the columns in order; MERGE_TRAIN is the last
    // column, after STAGES.
    let header = lines[0];
    let mut pos = 0;
    for col in [
        "SELECTED",
        "NAME",
        "OPEN",
        "IN_PROGRESS",
        "ATTENTION",
        "OVERDUE",
        "COVERAGE",
        "STAGES",
        "MERGE_TRAIN",
    ] {
        let i = header[pos..]
            .find(col)
            .unwrap_or_else(|| panic!("header missing {col}: {header}"));
        pos += i + col.len();
    }
    assert!(
        header.ends_with("MERGE_TRAIN"),
        "MERGE_TRAIN is the last column: {header:?}"
    );

    // The existing STAGES cell stays, and the new cell is
    // <queued>/<head>/<ok|failed|-> with no spaces; the last column is
    // never padded, so the line ends with the cell.
    let alpha_line = lines
        .iter()
        .find(|l| l.contains("alpha"))
        .expect("a line per project");
    assert!(alpha_line.contains("plan=1,code=2"), "{alpha_line:?}");
    assert!(
        alpha_line.ends_with("2/GH-12/ok"),
        "cell <queued>/<head>/<ok|failed|->: {alpha_line:?}"
    );

    for l in lines {
        assert!(!l.ends_with(' '), "no trailing spaces: {l:?}");
    }
    assert!(text.ends_with('\n'), "ends with a newline");
}

#[test]
fn render_status_table_merge_train_defaults_without_train_state() {
    let v = json!({
        "registry": "/x/projects.toml",
        "selected": "alpha",
        "projects": [
            {
                "name": "alpha",
                "config": "/x/alpha/fabricate.toml",
                "selected": true,
                "exists": true,
                "status": {
                    "factory": "demo",
                    "tickets": { "open": 0, "in_progress": 0 },
                    "attention": 0,
                    "overdue": [],
                    "coverage_percent": null,
                    "stages": {},
                    "merge_train": {
                        "queued": 0,
                        "head": null,
                        "deploy_ok": null
                    }
                }
            }
        ],
        "counts": { "total": 1 }
    });
    let text = projects::render_status_table(&v);
    let alpha_line = text
        .lines()
        .find(|l| l.contains("alpha"))
        .expect("a line per project");
    assert!(
        alpha_line.ends_with("0/-/-"),
        "empty queue, no head, no deploy recorded: {alpha_line:?}"
    );
    assert!(
        !alpha_line.ends_with(' '),
        "no trailing spaces: {alpha_line:?}"
    );
}

#[test]
fn render_status_table_failed_deploy_shows_failed() {
    let v = json!({
        "registry": "/x/projects.toml",
        "selected": "alpha",
        "projects": [
            {
                "name": "alpha",
                "config": "/x/alpha/fabricate.toml",
                "selected": true,
                "exists": true,
                "status": {
                    "factory": "demo",
                    "tickets": { "open": 1, "in_progress": 0 },
                    "attention": 0,
                    "overdue": [],
                    "coverage_percent": null,
                    "stages": {},
                    "merge_train": {
                        "queued": 1,
                        "head": "GH-7",
                        "deploy_ok": false
                    }
                }
            }
        ],
        "counts": { "total": 1 }
    });
    let text = projects::render_status_table(&v);
    let alpha_line = text
        .lines()
        .find(|l| l.contains("alpha"))
        .expect("a line per project");
    assert!(
        alpha_line.ends_with("1/GH-7/failed"),
        "a last deploy ok: false: {alpha_line:?}"
    );
}

#[test]
fn render_status_table_null_status_shows_a_dash_in_merge_train() {
    let v = json!({
        "registry": "/x/projects.toml",
        "selected": "alpha",
        "projects": [
            {
                "name": "alpha",
                "config": "/x/alpha/fabricate.toml",
                "selected": true,
                "exists": false,
                "status": null,
                "error": {
                    "reason": "config_unloadable",
                    "message": "cannot read config"
                }
            }
        ],
        "counts": { "total": 1 }
    });
    let text = projects::render_status_table(&v);
    let alpha_line = text
        .lines()
        .find(|l| l.contains("alpha"))
        .expect("a line per project");
    assert!(
        alpha_line.contains("error: config_unloadable"),
        "STAGES keeps the reason: {alpha_line:?}"
    );
    assert!(
        alpha_line.ends_with('-'),
        "MERGE_TRAIN is a dash: {alpha_line:?}"
    );
}

#[test]
fn render_status_table_without_a_merge_train_summary_does_not_panic() {
    let v = json!({
        "registry": "/x/projects.toml",
        "selected": "alpha",
        "projects": [
            {
                "name": "alpha",
                "config": "/x/alpha/fabricate.toml",
                "selected": true,
                "exists": true,
                "status": {
                    "factory": "demo",
                    "tickets": { "open": 1, "in_progress": 0 },
                    "attention": 0,
                    "overdue": [],
                    "coverage_percent": null,
                    "stages": {}
                }
            }
        ],
        "counts": { "total": 1 }
    });
    let text = projects::render_status_table(&v);
    let alpha_line = text
        .lines()
        .find(|l| l.contains("alpha"))
        .expect("a line per project");
    assert!(
        alpha_line.ends_with("-/-/-"),
        "a missing merge_train object: {alpha_line:?}"
    );
}
