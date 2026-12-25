//! Greenfield scaffolding (docs/readiness.md): `repo.scaffold` lays out a
//! clean new repo in an **empty** directory (layout, a passing test, hooks,
//! a CI stub, Fabricate's rules), commits it, and announces
//! `repo.scaffolded`, which goes through the same readiness audit as any
//! repo. Anything that is not an empty (or absent) directory is refused and
//! left exactly as it was: Fabricate never scaffolds into a real repo.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

use crate::config::Config;
use crate::event::Event;

pub const LANGUAGES: &[&str] = &["python", "rust"];

const RULES: &str = include_str!("../../../docs/RULES.md");

struct File {
    path: String,
    text: String,
    exec: bool,
}

fn f(path: &str, text: impl Into<String>) -> File {
    File {
        path: path.to_owned(),
        text: text.into(),
        exec: false,
    }
}

fn x(path: &str, text: impl Into<String>) -> File {
    File {
        exec: true,
        ..f(path, text)
    }
}

fn valid_name(n: &str) -> bool {
    let mut cs = n.chars();
    cs.next().is_some_and(|c| c.is_ascii_lowercase())
        && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The files of a new repo, with each language's check and layout.
fn files(language: &str, name: &str) -> Vec<File> {
    let ident = name.replace('-', "_");
    let (check, ignore, lint, test_hint) = match language {
        "python" => (
            format!(
                "#!/bin/sh\n# Fast local checks: the same lint and tests the coder's end-of-task\n# hook and CI run.\nset -e\ncd \"$(dirname \"$0\")/..\"\npython3 -m compileall -q {ident} tests\npython3 -m unittest discover -s tests -t . -q\n"
            ),
            "__pycache__/\n*.pyc\n.venv/\n".to_owned(),
            format!("lint = [\"python3\", \"-m\", \"compileall\", \"-q\", \"{ident}\", \"tests\"]\n"),
            "[\"python3\", \"-m\", \"unittest\", \"discover\", \"-s\", \"tests\", \"-t\", \".\", \"-k\", \"{test}\"]",
        ),
        _ => (
            "#!/bin/sh\n# Fast local checks: the same lint and tests the coder's end-of-task\n# hook and CI run.\nset -e\ncd \"$(dirname \"$0\")/..\"\ncargo clippy -q --all-targets -- -D warnings\ncargo test -q\n".to_owned(),
            "target/\n".to_owned(),
            "lint = [\"cargo\", \"clippy\", \"-q\", \"--all-targets\", \"--\", \"-D\", \"warnings\"]\n".to_owned(),
            "[\"cargo\", \"test\", \"-q\", \"--test\", \"{stem}\", \"{test}\"]",
        ),
    };
    let mut out = vec![
        f("README.md", format!(
            "# {name}\n\nScaffolded by Fabricate ({language}).\n\n## Checks\n\n`scripts/check.sh` runs the fast local lint and the tests. The pre-commit\nhook runs it; turn hooks on in a fresh clone with\n`git config core.hooksPath .githooks`.\n\n## How work is done here\n\nRead [docs/RULES.md](docs/RULES.md) first. One behaviour per spec, one\nfailing-first acceptance test, plans grilled before coding. Specs go in\n`specs/`, plans in `plans/`. Lessons go in [docs/LESSONS.md](docs/LESSONS.md).\n\nCI is a stub in [docs/ci/](docs/ci/) until you enable it.\n"
        )),
        f("docs/RULES.md", RULES),
        f("docs/LESSONS.md", "# Lessons\n\nIncidents and near-misses go here. A lesson is not done until it has a check\nor a rule that would have caught it (docs/RULES.md §9).\n"),
        f("docs/ci/ci.yml", "# A stub, not enabled. Copy to .github/workflows/ci.yml (a token that can write\n# workflows is needed to push it) when you want CI.\nname: ci\non: [push, pull_request]\njobs:\n  check:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: scripts/check.sh\n"),
        f("docs/ci/README.md", "# CI stub\n\n`ci.yml` runs `scripts/check.sh`, the same checks as the pre-commit hook.\nIt is kept here, not in `.github/workflows/`, so it does nothing until you\ndecide to move it there.\n"),
        x("scripts/check.sh", check),
        x(".githooks/pre-commit", "#!/bin/sh\nexec \"$(git rev-parse --show-toplevel)/scripts/check.sh\"\n"),
        f(".fabricate/readiness.toml", format!("# Commands the Fabricate readiness audit runs (docs/readiness.md).\n{lint}")),
        f("fabricate.toml.example", format!(
            "# An example Fabricate factory config for this repo. Copy it, set\n# `checkout` and `[repo]`, and add lanes and routes (docs/coder.md).\n[repo]\nforge = \"github\"\nowner = \"you\"\nname = \"{name}\"\ncheckout = \".\"\n\n[coder]\ncommand = [\"your-coder-cli\"]\ntest = {test_hint}\n\n[hooks]\nend_of_task = [[\"scripts/check.sh\"]]\n\n[readiness]\n# Autonomy stays off until `repo.audit` says ready.\nrequire_ready = true\n"
        )),
        f(".gitignore", ignore),
        f("specs/.gitkeep", ""),
        f("plans/.gitkeep", ""),
    ];
    if language == "python" {
        out.extend([
            f("pyproject.toml", format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\nrequires-python = \">=3.9\"\n")),
            f(&format!("{ident}/__init__.py"), "def greet(name):\n    return f\"hello, {name}\"\n"),
            f("tests/__init__.py", ""),
            f(&format!("tests/test_{ident}.py"), format!(
                "import unittest\n\nfrom {ident} import greet\n\n\nclass Greet(unittest.TestCase):\n    def test_greets_by_name(self):\n        self.assertEqual(greet(\"world\"), \"hello, world\")\n"
            )),
        ]);
    } else {
        out.extend([
            f("Cargo.toml", format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lints.rust]\nunsafe_code = \"forbid\"\n\n[lints.clippy]\nall = \"warn\"\n")),
            f("src/lib.rs", "pub fn greet(name: &str) -> String {\n    format!(\"hello, {name}\")\n}\n"),
            f("tests/smoke.rs", format!(
                "use {ident}::greet;\n\n#[test]\nfn greets_by_name() {{\n    assert_eq!(greet(\"world\"), \"hello, world\");\n}}\n"
            )),
        ]);
    }
    out
}

fn git(cfg: &Config, dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(cfg.tools.git());
    c.arg("-C").arg(dir);
    if let Some(n) = &cfg.merge.author_name {
        c.arg("-c").arg(format!("user.name={n}"));
    }
    if let Some(e) = &cfg.merge.author_email {
        c.arg("-c").arg(format!("user.email={e}"));
    }
    let o = c
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ))
    }
}

/// Handle a `repo.scaffold` job: `{"language": "python"|"rust", "name": ...}`
/// (the name defaults to `[repo] name`). `Err` is a refusal; nothing is left
/// behind.
pub fn scaffold(cfg: &Config, job: &Event) -> Result<(&'static str, Value), String> {
    let repo = cfg.repo.as_ref();
    let dir = repo
        .and_then(|r| r.checkout.clone())
        .ok_or("no `repo.checkout` is configured to scaffold into")?;
    let language = job
        .payload
        .get("language")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "`repo.scaffold` payload needs `language` (one of: {})",
                LANGUAGES.join(", ")
            )
        })?
        .to_owned();
    if !LANGUAGES.contains(&language.as_str()) {
        return Err(format!(
            "no scaffold for `{language}`; available: {}",
            LANGUAGES.join(", ")
        ));
    }
    let name = job
        .payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| repo.map(|r| r.name.clone()))
        .unwrap_or_default();
    if !valid_name(&name) {
        return Err(format!(
            "the repo name `{name}` must be lowercase letters, digits and `-`, starting with a letter"
        ));
    }
    let existed = dir.exists();
    if existed {
        let empty = dir.is_dir()
            && fs::read_dir(&dir)
                .map_err(|e| e.to_string())?
                .next()
                .is_none();
        if !empty {
            return Err(format!(
                "{} is not empty: Fabricate scaffolds only into an empty directory, never into an existing repo",
                dir.display()
            ));
        }
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let result = lay_out(cfg, &dir, &language, &name);
    if result.is_err() {
        // The directory was empty or ours: leave it empty or gone.
        if existed {
            if let Ok(rd) = fs::read_dir(&dir) {
                for e in rd.filter_map(Result::ok) {
                    let p = e.path();
                    let _ = if p.is_dir() {
                        fs::remove_dir_all(p)
                    } else {
                        fs::remove_file(p)
                    };
                }
            }
        } else {
            let _ = fs::remove_dir_all(&dir);
        }
    }
    let (listed, commit) = result?;
    Ok((
        "repo.scaffolded",
        json!({
            "path": dir, "language": language, "name": name,
            "files": listed, "commit": commit,
        }),
    ))
}

/// Give `p` the executable bit. On Unix this sets the mode bits; on
/// non-Unix targets there are no mode bits, so this is a no-op (git tracks
/// the executable bit itself only on Unix).
fn make_executable(p: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        Ok(())
    }
}

fn lay_out(
    cfg: &Config,
    dir: &Path,
    language: &str,
    name: &str,
) -> Result<(Vec<String>, String), String> {
    let all = files(language, name);
    for file in &all {
        let p = dir.join(&file.path);
        fs::create_dir_all(p.parent().expect("file has a parent")).map_err(|e| e.to_string())?;
        fs::write(&p, &file.text).map_err(|e| e.to_string())?;
        if file.exec {
            make_executable(&p)?;
        }
    }
    git(cfg, dir, &["init", "-q", "-b", "main"])?;
    git(cfg, dir, &["add", "-A"])?;
    git(
        cfg,
        dir,
        &[
            "commit",
            "-q",
            "-m",
            &format!("Scaffold {name} ({language}) with Fabricate"),
        ],
    )?;
    // Hooks are turned on after the first commit, so scaffolding itself is
    // not gated by them.
    git(cfg, dir, &["config", "core.hooksPath", ".githooks"])?;
    let commit = git(cfg, dir, &["rev-parse", "HEAD"])?;
    let mut listed: Vec<String> = all.into_iter().map(|f| f.path).collect();
    listed.sort();
    Ok((listed, commit))
}

#[cfg(test)]
mod tests {
    use super::make_executable;

    #[test]
    fn executable_step_works_cross_platform() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("check.sh");
        std::fs::write(&p, "#!/bin/sh\n").expect("write the temp file");
        make_executable(&p).expect("make_executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p)
                .expect("metadata")
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "the file must have executable bits");
        }
    }
}
