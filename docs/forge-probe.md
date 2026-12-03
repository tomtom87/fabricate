# The forge probe: Fabricate's merge stage against the real `gh`

Until 2026-12-03 every test of the GitHub adapter ran against a fake `gh` that
I wrote. This is the record of running it against the real one.

## What was run

- **Where:** the private repository `tomtom87/fabricate` (it stayed private;
  `docs/ci` and `.github/` were not touched).
- **Tools:** `gh` 2.103.0, signed in through the `GH_TOKEN` environment
  variable (a fine-grained token with admin on that repository), on the
  Linux box described in [proven.md](proven.md). The adapter was built from
  `4ea603f`.
- **How:** a factory in `examples/forge-probe/` (a ticket `forge-probe`, a
  scripted coder that adds `probe/forge-probe.txt` and a test, the `coder` and
  `merge` stages, no gate or grill) over a fresh clone of the repository. The
  real `fabricated work merge` re-ran the hooks, committed the two spec files
  on `fabricate/forge-probe`, pushed the branch to GitHub with plain git, and
  opened a pull request through `GithubCli`. `tools/gh-record` ran the real
  `gh` and recorded every call.
- **Result:** pull request **#1**,
  https://github.com/tomtom87/fabricate/pull/1, branch `fabricate/forge-probe`,
  one commit `fbfce06` by Tom, two files (`probe/forge-probe.txt`,
  `tests/forge-probe.sh`, +2 −0), mergeable. Fabricate announced `pr.opened`
  with number 1 and that URL.
- **Cleanup:** the pull request was **closed without merging** (2026-12-03,
  13:15 UTC, 8:15 PM ICT) and the remote branch deleted with `git push origin
  --delete` (no force). `main` stayed at `4ea603f`. No pull request is open and
  no probe branch remains on the remote.

## What real `gh` returned, against what the fake assumed

| Call | Fake `gh` printed | Real `gh` 2.103.0 printed | Match |
|---|---|---|---|
| `gh pr list --repo R --head B --state open --json number,url`, no PR | `[]` | `[]`, exit 0 | yes |
| `gh pr create --repo R --head B --base main --title T --body X` | the URL on one line | `https://github.com/tomtom87/fabricate/pull/1` on stdout, nothing on stderr, exit 0 | yes |
| the same `pr list` once the PR exists | `[{"number":N,"url":"…"}]` | `[{"number":1,"url":"https://github.com/tomtom87/fabricate/pull/1"}]` | yes |
| a second `merge` of the same branch (nothing new to commit) | | `find_open` found PR 1, the stage announced `pr.updated`, number 1, and no second pull request was created | yes |
| `pr list` with a bad token | `HTTP 403: Resource not accessible by personal access token` (my invention) | `HTTP 401: Bad credentials (https://api.github.com/graphql)` and `Try authenticating with:  gh auth login -h github.com`, exit 1 | **different words**, same classification: `Refused` (401 and "bad credentials" are in the adapter's list) |
| `pr list` for a repository that does not exist | not modelled | `GraphQL: Could not resolve to a Repository with the name 'tomtom87/no-such-repo-xyz'. (repository)`, exit 1 | new: classed `Failed` |
| `pr create` for a branch that is not on the remote | not modelled | `pull request create failed: GraphQL: Head sha can't be blank, Base sha can't be blank, No commits between main and fabricate/does-not-exist, Head ref must be a branch (createPullRequest)`, exit 1; nothing was created | new: classed `Failed` |

So **the adapter needed no change**: its arguments, the JSON it parses, the
URL it reads from stdout, and its refused-or-failed classification all agree
with the real tool. What the probe added is tests that pin the real words
(`crates/fabricate-core/tests/forge.rs`: three tests whose fake `gh` prints
real `gh`'s error text, and one read-only test against the real `gh`, which
runs only when `FABRICATE_REAL_GH_REPO=owner/name` is set and opens nothing).

One thing to know rather than fix: GitHub says "Could not resolve to a
Repository" both for a repository that does not exist and for a private one the
token cannot see, so the adapter reports it as a plain failure with GitHub's
words, not a refusal. A wrong owner or name and a token without access look the
same.

## The `[merge] token` path (2026-12-03, later the same evening)

The first probe's `gh` inherited `GH_TOKEN` from the process, which is the
case where `[merge] token` is unset. This second run is the other case: the
adapter resolves a `[secrets.*]` reference and hands it to `gh` as `GH_TOKEN`.

- **Where:** again the private repository `tomtom87/fabricate` (it stayed
  private; `docs/ci` and `.github/` were not touched). A scratch private
  repository was preferred; `gh repo create tomtom87/fabricate-probe-token
  --private` failed with `Resource not accessible by personal access token
  (createRepository)`, so this token cannot create repositories and the
  existing private repo was used, as the last resort the brief allowed.
- **Tools:** the same `gh` 2.103.0 and the same fine-grained token, the
  adapter built from `73e24f8`. The token was copied into a mode-0600 file
  *outside* the repository and named in config as
  `[secrets.forge_token] file = "..."` with `[merge] token = "forge_token"`.
  The file was overwritten and deleted after the run. The token itself was
  never printed, never committed, and never written into a log.
- **How the inheritance was ruled out.** `fabricated` was started with
  `GH_TOKEN` and `GITHUB_TOKEN` set to a sentinel that cannot authenticate
  (a `gh pr list` with only that sentinel returned `HTTP 401: Bad
  credentials`), and with `GH_CONFIG_DIR` pointed at an empty directory so
  `gh` had no stored `hosts.yml`. `git push` is not part of the adapter, so
  it used a credential helper that read the same token file (no
  `GIT_TRACE`). `tools/gh-record` logged where `GH_TOKEN` came from by
  comparing it to the sentinel and to the file, never the value.
- **Result:** pull request **#2**,
  https://github.com/tomtom87/fabricate/pull/2, branch
  `fabricate/token-path-probe`, one commit `de1bbde` by Tom, two files
  (`probe/token-path-probe.txt`, `tests/token-path-probe.sh`, +2 −0),
  mergeable. Fabricate announced `pr.opened` with number 2 and that URL.
  Both `gh pr list` and `gh pr create` logged `gh-token:
  from-referenced-file` and `github-token: inherited-sentinel`: the child
  `gh` saw the file's token as `GH_TOKEN`, while the inherited
  `GITHUB_TOKEN` was still the sentinel, and `gh` used `GH_TOKEN`. The
  adapter needed no change. A unit test
  (`a_referenced_token_overrides_an_inherited_gh_token`) pins that
  overwrite against a fake `gh`.
- **Cleanup:** the pull request was **closed without merging** (2026-12-03,
  13:24 UTC, 8:24 PM ICT) and the remote branch deleted with `git push
  origin --delete` (no force). `main` stayed at `73e24f8`. No pull request
  is open and no probe branch remains on the remote.

## What this does not show

- **One repository, one token type, one `gh` version, one platform.** Not an
  organisation repository, a fork, GitHub Enterprise, an SSH remote, a draft,
  reviewers, labels, or a repository with branch protection or required checks.
  This token cannot create a repository, so a scratch repo was not used.
- **The env-reference form** (`[secrets.forge_token] env = "..."`) was not
  run against the real `gh` (one throwaway pull request only). Resolving an
  env reference and handing it over is covered by unit tests; the real run
  used a file reference.
- **The scrubbing of a token from error text** is still tested only with
  the fake `gh`.
- **Rate limits, an outage, a slow GitHub.** Not seen.
- **The push** is still plain `git push`, not part of the forge adapter. In
  the first probe it used whatever credentials git already had; in the
  token-path probe it used a credential helper that read the token file,
  because the process environment's `GH_TOKEN` was the sentinel.
- **Fabricate does not merge the pull request, or read its review state.**
- **A real coder.** The commit was written by a script.
