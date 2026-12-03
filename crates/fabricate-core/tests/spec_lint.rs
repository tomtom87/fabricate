//! Spec format and lint (docs/RULES.md §1, §5; docs/specs.md).

use fabricate_core::spec::{lint, Limits, Spec};

const GOOD: &str = "\
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Depends: none
Files:
- crates/core/src/worktree.rs
- crates/core/src/dispatcher.rs
- crates/core/tests/tickets.rs
Guard: crates/core/tests/worktree.rs

## Tests
Acceptance: crates/core/tests/tickets.rs::closing_removes_the_worktree
New: crates/core/tests/tickets.rs::closing_removes_the_worktree
Update: none
";

fn rules(text: &str) -> Vec<&'static str> {
    let spec = Spec::parse(text);
    let mut r: Vec<_> = lint(&spec, &Limits::default())
        .into_iter()
        .map(|f| f.rule)
        .collect();
    // One rule can raise several messages; the tests name the rule once.
    r.dedup();
    r
}

fn messages(text: &str) -> String {
    lint(&Spec::parse(text), &Limits::default())
        .into_iter()
        .map(|f| format!("{}: {}", f.rule, f.message))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_good_spec_is_clean() {
    assert_eq!(messages(GOOD), "");
}

#[test]
fn the_spec_parses_its_header_files_and_tests() {
    let s = Spec::parse(GOOD);
    assert_eq!(s.name.as_deref(), Some("close-ticket"));
    assert_eq!(s.behaviours.len(), 1);
    assert_eq!(
        s.wiring.as_deref(),
        Some("the `ticket.closed` route, owned by this spec")
    );
    let paths: Vec<_> = s.files.iter().map(|f| (f.path.as_str(), f.guard)).collect();
    assert_eq!(
        paths,
        vec![
            ("crates/core/src/worktree.rs", false),
            ("crates/core/src/dispatcher.rs", false),
            ("crates/core/tests/tickets.rs", false),
            ("crates/core/tests/worktree.rs", true),
        ]
    );
    assert_eq!(s.code_files().len(), 2);
    assert_eq!(s.counted_files().len(), 3, "guard tests are not counted");
    let acc = s.acceptance.as_ref().unwrap();
    assert_eq!(
        (acc.file.as_str(), acc.test.as_str()),
        (
            "crates/core/tests/tickets.rs",
            "closing_removes_the_worktree"
        )
    );
    assert!(s.depends.is_empty());
}

#[test]
fn new_entries_and_inline_guards_are_marked() {
    let s = Spec::parse(&GOOD.replace(
        "- crates/core/src/dispatcher.rs",
        "- crates/core/src/close.rs (new)\n- crates/core/tests/inbox.rs (guard)",
    ));
    let f: Vec<_> = s
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.new, f.guard))
        .collect();
    assert!(
        f.contains(&("crates/core/src/close.rs", true, false)),
        "{f:?}"
    );
    assert!(
        f.contains(&("crates/core/tests/inbox.rs", false, true)),
        "{f:?}"
    );
}

#[test]
fn a_title_with_a_name_is_required() {
    assert_eq!(
        rules(&GOOD.replace("# close-ticket: ", "# ")),
        vec!["title"]
    );
    assert_eq!(
        rules(&GOOD.replacen(
            "# close-ticket: Remove a ticket's worktree when it closes\n",
            "",
            1
        )),
        vec!["title"]
    );
}

#[test]
fn exactly_one_behaviour_per_spec() {
    assert_eq!(
        rules(&GOOD.replace("Behaviour: ", "Summary: ")),
        vec!["behaviour"]
    );
    let two = GOOD.replace(
        "Wiring:",
        "Behaviour: it also prunes stale branches.\nWiring:",
    );
    assert_eq!(rules(&two), vec!["behaviour"]);
    assert!(messages(&two).contains("split"), "{}", messages(&two));
}

#[test]
fn more_than_two_code_files_is_split_and_says_where_the_limit_comes_from() {
    let three = GOOD.replace(
        "- crates/core/tests/tickets.rs",
        "- crates/core/src/tickets.rs\n- crates/core/tests/tickets.rs",
    );
    assert_eq!(rules(&three), vec!["code-files"]);
    let m = messages(&three);
    assert!(m.contains("3 code files") && m.contains("at most 2"), "{m}");
    assert!(
        m.contains("RULES.md §5"),
        "the message cites the measured source: {m}"
    );
}

#[test]
fn more_than_seven_listed_files_is_split_but_guards_are_free() {
    let mut extra = String::new();
    for i in 0..5 {
        extra.push_str(&format!("- docs/note{i}.md\n"));
    }
    let eight = GOOD.replace("Guard:", &format!("{extra}Guard:"));
    assert_eq!(rules(&eight), vec!["listed-files"]);
    assert!(
        messages(&eight).contains("8 listed files"),
        "{}",
        messages(&eight)
    );

    let mut guards = String::new();
    for i in 0..10 {
        guards.push_str(&format!("Guard: crates/core/tests/g{i}.rs\n"));
    }
    assert_eq!(
        messages(&GOOD.replace("\n## Tests", &format!("{guards}\n## Tests"))),
        ""
    );
}

#[test]
fn limits_are_configurable() {
    let strict = Limits {
        max_code_files: 1,
        ..Limits::default()
    };
    let f = lint(&Spec::parse(GOOD), &strict);
    assert_eq!(
        f.iter().map(|f| f.rule).collect::<Vec<_>>(),
        vec!["code-files"]
    );
}

#[test]
fn files_must_be_listed_and_be_paths() {
    let no_files = GOOD
        .replace("Files:\n", "")
        .replace("- crates/core/src/worktree.rs\n", "")
        .replace("- crates/core/src/dispatcher.rs\n", "")
        .replace("- crates/core/tests/tickets.rs\n", "");
    assert!(
        rules(&no_files).contains(&"files"),
        "{}",
        messages(&no_files)
    );
    let bare = GOOD.replace("- crates/core/src/worktree.rs", "-\n- mode");
    assert!(rules(&bare).contains(&"files"), "{}", messages(&bare));
}

#[test]
fn one_acceptance_test_that_fails_first() {
    // Missing.
    let none = GOOD.replace(
        "Acceptance: crates/core/tests/tickets.rs::closing_removes_the_worktree\n",
        "",
    );
    assert_eq!(rules(&none), vec!["acceptance"]);
    // Two.
    let two = GOOD.replace(
        "New: ",
        "Acceptance: crates/core/tests/tickets.rs::other\nNew: ",
    );
    assert_eq!(rules(&two), vec!["acceptance"]);
    // Not in Files.
    let elsewhere = GOOD.replace(
        "Acceptance: crates/core/tests/tickets.rs::",
        "Acceptance: crates/core/tests/other.rs::",
    );
    assert_eq!(rules(&elsewhere), vec!["acceptance"]);
    // An existing test that is only updated is not failing-first...
    let updated = GOOD
        .replace(
            "New: crates/core/tests/tickets.rs::closing_removes_the_worktree",
            "New: none",
        )
        .replace(
            "Update: none",
            "Update: crates/core/tests/tickets.rs::closing_removes_the_worktree",
        );
    assert_eq!(rules(&updated), vec!["acceptance"]);
    assert!(
        messages(&updated).contains("fail first"),
        "{}",
        messages(&updated)
    );
    // ...unless the spec says it will fail first.
    let marked = updated.replace(
        "Update: crates/core/tests/tickets.rs::closing_removes_the_worktree",
        "Update: crates/core/tests/tickets.rs::closing_removes_the_worktree (fails first)",
    );
    assert_eq!(messages(&marked), "");
    // Not a test file.
    let code = GOOD.replace(
        "Acceptance: crates/core/tests/tickets.rs::",
        "Acceptance: crates/core/src/worktree.rs::",
    );
    assert!(rules(&code).contains(&"acceptance"), "{}", messages(&code));
}

#[test]
fn a_tests_section_with_new_and_update_is_required_for_code() {
    let no_update = GOOD.replace("Update: none\n", "");
    assert_eq!(rules(&no_update), vec!["tests"]);
}

#[test]
fn the_wiring_owner_is_named_or_none() {
    assert_eq!(
        rules(&GOOD.replace(
            "Wiring: the `ticket.closed` route, owned by this spec\n",
            ""
        )),
        vec!["wiring"]
    );
    assert_eq!(
        messages(&GOOD.replace(
            "Wiring: the `ticket.closed` route, owned by this spec",
            "Wiring: none"
        )),
        ""
    );
}

#[test]
fn a_wiring_spec_is_its_own_tiny_spec() {
    let wiring = GOOD.replace("Depends: none", "Kind: wiring\nDepends: none");
    // Two code files: too big for a wiring spec.
    assert_eq!(rules(&wiring), vec!["wiring-size"]);
    let tiny = wiring.replace("- crates/core/src/dispatcher.rs\n", "");
    assert_eq!(messages(&tiny), "");
    assert!(Spec::parse(&tiny).is_wiring());
}

#[test]
fn a_spec_that_proposes_a_timer_is_rejected() {
    for bad in [
        "Run it every 5 minutes.",
        "Retry after 30 seconds.",
        "Add a cron line for it.",
        "A polling loop checks the dir.",
        "Sleep until the file appears.",
    ] {
        let t = GOOD.replace("\n## Tests", &format!("\n{bad}\n\n## Tests"));
        assert_eq!(rules(&t), vec!["timer"], "{bad}");
        assert!(messages(&t).contains("what event"), "{}", messages(&t));
    }
    // Saying it does not use one is fine.
    let ok = GOOD.replace(
        "\n## Tests",
        "\nNo polling and no timers: it reacts to the event.\n\n## Tests",
    );
    assert_eq!(messages(&ok), "");
}

#[test]
fn depends_lists_are_parsed() {
    let s = Spec::parse(&GOOD.replace("Depends: none", "Depends: open-ticket, `probe-git`"));
    assert_eq!(s.depends, vec!["open-ticket", "probe-git"]);
}

#[test]
fn a_spec_with_no_code_needs_no_tests_section_but_still_one_behaviour() {
    let docs = "\
# doc-close: Document ticket close
Behaviour: the README says how to close a ticket.
Wiring: none
Files:
- README.md
";
    assert_eq!(rules(docs), vec!["acceptance"], "{}", messages(docs));
}
