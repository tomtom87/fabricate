## Linked issue

Fixes # — link the GitHub issue this pull request addresses.

## Failing-first test (TDD)

Name the test that failed before the change and now passes:

- Test: `cargo test -p <crate> --test <file stem> -- --exact <test>`
- Red: the test failed before the change because ...
- Green: the change makes it pass.

## Checks

- [ ] I ran `scripts/check.sh` and it passes before pushing.
- [ ] The change stays within the files the spec lists.
