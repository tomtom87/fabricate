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
