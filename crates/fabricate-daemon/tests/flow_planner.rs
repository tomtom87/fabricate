#![cfg(unix)]
//! Flow scenario F16: an issue is fetched from the forge, planned into a
//! spec by the `planner` stage, and linted by the `spec-lint` stage. Real
//! `fabricated` processes, real git, a fake `gh` and a scripted planner.

mod common;

use std::path::PathBuf;

use common::*;

/// The fake GitHub: answers `issue view` with one issue.
const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'issue view') echo '{"number":1,"title":"Add two numbers","body":"`add 2 3` prints 5.","labels":[{"name":"demo"}]}' ;;
esac
"#;

/// A planner that always prints a clean spec.
const GOOD_PLANNER: &str = r#"
cat <<'SPEC'
# add-two-numbers: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: the `add` command, owned by this spec
Depends: none
Files:
- src/main.rs (new)
- tests/add.rs (new)

## Tests
Acceptance: tests/add.rs::add_two
New: tests/add.rs::add_two
Update: none
SPEC
"#;

/// A planner that always prints a spec with three code files: over the
/// limit, so it never passes the lint and escalates.
const BAD_PLANNER: &str = r#"
cat <<'SPEC'
# never-passes: A spec that never passes the lint
Behaviour: does a thing.
Wiring: the route, owned by this spec
Files:
- src/a.rs (new)
- src/b.rs (new)
- src/c.rs (new)
- tests/never.rs (new)

## Tests
Acceptance: tests/never.rs::never_test
New: tests/never.rs::never_test
Update: none
SPEC
"#;

struct F16 {
    dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    cfg: PathBuf,
}

/// A factory over a real git checkout, with a fake `gh` and a scripted
/// planner command.
fn rig(planner: &str) -> F16 {
    let dir = tempfile::tempdir().unwrap();
    let co = init_repo(dir.path());
    std::fs::create_dir_all(co.join("specs")).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let gh = script(tools.path(), "gh", GH);
    let planner = script(tools.path(), "planner", planner);
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f16"
state_root = "root"

[repo]
forge = "github"
owner = "demo"
name = "demo"
checkout = "checkout"

[tools]
gh = "{gh}"

[planner]
command = ["{planner}"]

[[lanes]]
name = "planner"
slots = 1
stage = "planner"

[[lanes]]
name = "specs"
slots = 1
stage = "spec-lint"

[[routes]]
kind = "issue.fetched"
lane = "planner"

[[routes]]
kind = "spec.saved"
lane = "specs"
"#,
            gh = gh.display(),
            planner = planner.display(),
        ),
    )
    .unwrap();
    F16 {
        dir,
        _tools: tools,
        cfg,
    }
}

impl F16 {
    fn co(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }
    /// The stage results a `work <lane> --drain` printed, as JSON lines.
    fn work(&self, lane: &str) -> Vec<serde_json::Value> {
        run(&self.cfg, &["work", lane, "--drain"])
            .lines()
            .map(json)
            .collect()
    }
    /// The one line whose `result` is `kind`.
    fn result(&self, lines: &[serde_json::Value], kind: &str) -> serde_json::Value {
        lines
            .iter()
            .find(|l| l["result"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("no `{kind}` among {lines:?}"))
    }
}

#[test]
fn f16_an_issue_becomes_a_linted_spec() {
    let f = rig(GOOD_PLANNER);
    // Fetch the issue: writes <state_root>/issues/1.md, emits issue.fetched.
    let v = json(&run(&f.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");
    assert_eq!(v["ticket"], "GH-1");

    // Route issue.fetched to the planner lane and queue the work order.
    run(&f.cfg, &["drain"]);

    // The planner plans the issue into a spec and announces spec.saved.
    let planner = f.work("planner");
    let saved = f.result(&planner, "spec.saved");
    assert_eq!(saved["detail"]["spec"], "specs/add-two-numbers.md");
    assert_eq!(saved["detail"]["name"], "add-two-numbers");
    assert_eq!(saved["detail"]["ticket"], "GH-1");

    // The spec file is in the checkout.
    let file = f.co().join("specs/add-two-numbers.md");
    assert!(file.is_file(), "{}", file.display());

    // Route spec.saved to the specs lane and lint it.
    run(&f.cfg, &["drain"]);
    let specs = f.work("specs");
    let linted = f.result(&specs, "spec.linted");
    assert_eq!(linted["detail"]["spec"], "specs/add-two-numbers.md");
    assert_eq!(linted["detail"]["name"], "add-two-numbers");
}

#[test]
fn f16_a_planner_that_never_passes_lint_escalates() {
    let f = rig(BAD_PLANNER);
    let v = json(&run(&f.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");

    run(&f.cfg, &["drain"]);
    let planner = f.work("planner");
    let esc = f.result(&planner, "spec.escalated");
    assert_eq!(esc["detail"]["ticket"], "GH-1");
    // Two attempts (the default budget), each kept with its findings.
    assert_eq!(esc["detail"]["attempts"], 2);
    let findings = esc["detail"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    assert!(findings[0][0]
        .as_str()
        .unwrap()
        .starts_with("code-files: 3 code files"));

    // Nothing was written.
    let specs_dir = f.co().join("specs");
    assert!(
        !std::fs::read_dir(&specs_dir).unwrap().any(|e| e
            .unwrap()
            .path()
            .extension()
            .is_some_and(|x| x == "md")),
        "a spec file was written on escalation"
    );
}
