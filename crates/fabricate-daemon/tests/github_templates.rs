//! Spec: issue-templates
//!
//! Verifies that the GitHub issue and pull request templates carry the
//! structured fields a factory ticket needs. The four template files are
//! plain text (YAML and Markdown), so this test reads them with
//! `std::fs::read_to_string` and checks the spec's required fields with
//! string operations only — no YAML crate, no new dependency.

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Read a repo-relative file as text, panicking with a clear message if it
/// is missing (the red run: none of the templates exist yet).
fn read(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

/// True when `hay` contains at least one of `needles`.
fn contains_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

/// The lines of the YAML `body:` section, i.e. everything after the line
/// that starts the `body:` key.
fn body_lines(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with("body:"))
        .expect("no body: line");
    lines[start + 1..].to_vec()
}

/// Split the `body:` section into its list-item blocks. A block starts at a
/// line whose first non-whitespace characters are `- ` and runs until the
/// next such line (or the end of the section).
fn body_items(text: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut in_item = false;
    for line in body_lines(text) {
        if line.trim_start().starts_with("- ") {
            if in_item {
                blocks.push(current.join("\n"));
            }
            current = vec![line];
            in_item = true;
        } else if in_item {
            current.push(line);
        }
    }
    if in_item {
        blocks.push(current.join("\n"));
    }
    blocks
}

#[test]
fn issue_and_pr_templates_carry_the_required_fields() {
    let bug_report = read(".github/ISSUE_TEMPLATE/bug_report.yml");
    let feature_request = read(".github/ISSUE_TEMPLATE/feature_request.yml");
    let config = read(".github/ISSUE_TEMPLATE/config.yml");
    let pr_template = read(".github/PULL_REQUEST_TEMPLATE.md");

    // Each issue template has a `name:` and a `body:` list whose items
    // carry `type:`, `id:` and `attributes:`.
    for (name, text) in [
        ("bug_report.yml", &bug_report),
        ("feature_request.yml", &feature_request),
    ] {
        assert!(text.contains("name:"), "{name}: missing name:");
        let items = body_items(text);
        assert!(!items.is_empty(), "{name}: body: is not a non-empty list");
        for (i, item) in items.iter().enumerate() {
            for key in ["type:", "id:", "attributes:"] {
                assert!(
                    item.contains(key),
                    "{name}: body item {i} missing {key:?}\n{item}"
                );
            }
        }
    }

    // bug_report.yml asks for steps to reproduce, expected and actual
    // behaviour, and the Fabricate version.
    let bug_lower = bug_report.to_lowercase();
    assert!(
        bug_lower.contains("steps to reproduce"),
        "bug_report.yml: no steps to reproduce"
    );
    assert!(
        contains_any(&bug_lower, &["expected behaviour", "expected behavior"]),
        "bug_report.yml: no expected behaviour"
    );
    assert!(
        contains_any(&bug_lower, &["actual behaviour", "actual behavior"]),
        "bug_report.yml: no actual behaviour"
    );
    assert!(
        bug_lower.contains("version"),
        "bug_report.yml: no Fabricate version"
    );

    // PULL_REQUEST_TEMPLATE.md mentions the linked issue, a failing-first
    // test (TDD) and the literal check script.
    let pr_lower = pr_template.to_lowercase();
    assert!(
        pr_lower.contains("linked issue"),
        "PULL_REQUEST_TEMPLATE.md: no linked issue"
    );
    assert!(
        pr_lower.contains("tdd"),
        "PULL_REQUEST_TEMPLATE.md: no failing-first test (TDD)"
    );
    assert!(
        pr_template.contains("scripts/check.sh"),
        "PULL_REQUEST_TEMPLATE.md: missing literal scripts/check.sh"
    );

    // config.yml keeps blank_issues_enabled set to true.
    let config_line = config
        .lines()
        .find(|l| l.contains("blank_issues_enabled"))
        .expect("config.yml: no blank_issues_enabled");
    assert!(
        config_line.contains("true"),
        "config.yml: blank_issues_enabled is not true: {config_line}"
    );
}
