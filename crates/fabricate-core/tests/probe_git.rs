use fabricate_core::probe::{GitVersion, COWORKTREE_MIN_GIT};

#[test]
fn parses_the_version_strings_real_gits_print() {
    for (text, want) in [
        ("git version 2.34.1\n", (2, 34, 1)),
        ("git version 2.47.3", (2, 47, 3)),
        ("git version 2.39.3 (Apple Git-145)\n", (2, 39, 3)),
        ("git version 2.43.0.windows.1", (2, 43, 0)),
        ("git version 2.45.0-rc1", (2, 45, 0)),
        ("git version 2.36", (2, 36, 0)),
    ] {
        let v = GitVersion::parse(text).unwrap_or_else(|| panic!("{text:?} should parse"));
        assert_eq!((v.major, v.minor, v.patch), want, "{text:?}");
    }
}

#[test]
fn rejects_text_that_is_not_a_git_version() {
    for bad in [
        "",
        "git version",
        "git version abc",
        "hello 2.36.0",
        "2.36.0",
    ] {
        assert!(GitVersion::parse(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn versions_compare_numerically_not_as_strings() {
    let v = |s: &str| GitVersion::parse(&format!("git version {s}")).unwrap();
    assert!(v("2.100.0") > v("2.36.0"));
    assert!(v("2.36.0") > v("2.35.9"));
    assert!(v("3.0.0") > v("2.99.99"));
    assert_eq!(v("2.36.0"), v("2.36.0"));
}

#[test]
fn coworktree_needs_git_2_36_or_newer() {
    let v = |s: &str| GitVersion::parse(&format!("git version {s}")).unwrap();
    assert_eq!(COWORKTREE_MIN_GIT.to_string(), "2.36.0");
    assert!(!v("2.34.1").supports_coworktree(), "gcmail's git");
    assert!(!v("2.35.9").supports_coworktree());
    assert!(v("2.36.0").supports_coworktree());
    assert!(v("2.47.3").supports_coworktree());
}

#[test]
fn displays_as_dotted_numbers() {
    let v = GitVersion::parse("git version 2.39.3 (Apple Git-145)").unwrap();
    assert_eq!(v.to_string(), "2.39.3");
}
