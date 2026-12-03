# Release readiness (secrets and licences)

Tom asked that a secrets scan and a third-party licence check be run before
this repository is made public. This is the record of those two checks, run
on 2026-12-03 (evening, Asia/Bangkok, UTC+7) against private
`tomtom87/fabricate` at `a5d7af1`. The repository was **not** made public.
`docs/ci` and `.github` were not touched. History was not rewritten.

These two checks are not a complete "ready to publish" list: they do not
cover trademark, a security review, whether the closed probe pull requests
should stay visible, or Tom's other open decisions in [PLAN.md](PLAN.md) §8.

## Secrets scan

### What was scanned

- Every commit on `main` (88 commits at `a5d7af1`).
- The closed probe branches, still reachable as `refs/pull/1/head`
  (`fbfce06`, PR #1) and `refs/pull/2/head` (`de1bbde`, PR #2). GitHub
  keeps those refs after the branches are deleted. Together with `main`
  that is **90 commits**, about 1.16 MB of unique blob data.
- There are no tags and no other branches on the remote.
- Tools: [gitleaks](https://github.com/gitleaks/gitleaks) 8.30.1 (with
  `--redact=100`), [trufflehog](https://github.com/trufflesecurity/trufflehog)
  3.100.1 (`--no-verification`, so nothing was live-tested against an API),
  and a targeted history search for known token prefixes, private-key
  blocks, basic-auth URLs, and credential-bearing paths. The scanners were
  installed only on the checking machine; they are not in this repository.

### Findings

**No secrets were found.** Gitleaks: "no leaks found" (90 commits).
Trufflehog: 0 findings on `main`, on each probe ref, and on a bare clone
that held all three as branches. The targeted search: 0 hits for GitHub
tokens (classic or fine-grained), AWS keys, private-key blocks, Slack or
OpenAI-style prefixes, JWTs, `GH_TOKEN=` / `GITHUB_TOKEN=` assignments with
a value, password or API-key assignments, `https://user:pass@` URLs, or
paths under `.ssh` / `.aws` / `.netrc`.

No file whose name looks like a secret (`.env`, `id_rsa`, `*.pem`,
`credentials`, a `secrets/token` path) was ever added in history. The
absolute path of the token file used in the [token-path probe](forge-probe.md)
does not appear in any commit. `gh-calls.log` is mentioned as a *filename*
the recorder writes (in `examples/forge-probe/`); no log file was committed.

The tests, examples and docs do contain **placeholders**, not live secrets:
names such as `forge_token` (a `[secrets.*]` entry name), and dummy values
used only in unit tests (`tok-123`, `tok-from-file`, `secret-abc`,
`inherited-bad`, `tok-probe-9`). Those are the values a fake `gh` is given
in-process. They are not credentials.

### If a secret had been found

The instruction was not to rewrite history. None was found, so nothing was
removed, and no commit was amended or force-pushed.

### If this repository is made public

The closed probe pull requests, and their head commits, will be visible on
GitHub (`/pull/1`, `/pull/2`, and `refs/pull/*/head`). Those commits add
only the throwaway probe files (`probe/forge-probe.txt`,
`probe/token-path-probe.txt`, and their tests). They contain no tokens.
That is still worth knowing before the repo goes public: making it public
publishes those pull request pages too.

## Third-party licence check

### This repository

[LICENSE](../LICENSE) is the MIT License, **Copyright (c) 2026 Tom
Whitbread**. The workspace `Cargo.toml` sets `license = "MIT"` for every
crate. README and [PLAN.md](PLAN.md) say the same.

### Cargo dependencies

`cargo license` 0.7.0, on the workspace, with and without `--avoid-dev-deps`.
**52** crates in the full graph (including the three workspace crates);
**49** third-party; **9** of those only in the dev graph (`tempfile` and
what it pulls). Every crate has a licence field. None is GPL, AGPL, or
unlicensed.

The full inventory, and the notices that must be kept, are in
[THIRD-PARTY.md](THIRD-PARTY.md). In short:

- Almost everything is MIT and/or Apache-2.0 (some also Zlib, Unlicense, or
  Apache-2.0 WITH LLVM-exception). Compatible with MIT distribution.
- `notify` 8.2.2 is CC0-1.0 (public-domain dedication). Compatible.
- `inotify` and `inotify-sys` are ISC. Compatible; their copyright notice
  is reproduced in [THIRD-PARTY.md](THIRD-PARTY.md).
- `unicode-ident` 1.0.27 is `(Apache-2.0 OR MIT) AND Unicode-3.0`. The
  Unicode term requires a notice; it is reproduced in
  [THIRD-PARTY.md](THIRD-PARTY.md). That notice was the only licence
  metadata gap this check fixed (it was missing from the repo before).
- `r-efi` 6.0.0 is `Apache-2.0 OR LGPL-2.1-or-later OR MIT`. The LGPL
  option is not forced; MIT is available. The crate is dev-only here.

### Vendored files, docs, examples

Nothing is vendored. Docs and examples are original to this repository, or
are tiny scripted stand-ins (coder, reviewer, fake `gh`) written for the
flows and the quickstart. `recipes/baseline-cpu-only` is a Fabricate recipe
and a result report from this machine, not a third-party package.
`docs/ci/ci.yml` is a workflow stub of our own and was not changed.

### How to rerun

```sh
# After fetching PR refs as well as main:
#   git fetch origin '+refs/pull/*/head:refs/remotes/origin/pr/*'
gitleaks detect --source . --log-opts="--all --full-history" --redact=100 --no-banner
trufflehog git --no-verification --no-update file://$PWD
cargo license
```

The versions used in this run are listed above. New dependencies, or a
`Cargo.lock` bump, need a fresh `cargo license` and an update of
[THIRD-PARTY.md](THIRD-PARTY.md) if a licence or a notice changes.

## From these two checks only

The history that would be published does not contain the tokens used to
talk to GitHub, and the dependency graph is compatible with MIT
distribution once the Unicode and ISC notices in [THIRD-PARTY.md](THIRD-PARTY.md)
are kept. That is not the same as "ready to go public": that remains Tom's
decision ([PLAN.md](PLAN.md) §8), and it still includes at least whether
the closed probe pull requests should stay visible, and everything else
that is not a secrets scan or a licence check.
