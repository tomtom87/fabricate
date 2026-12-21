# CI

[`ci.yml`](ci.yml) is the GitHub Actions workflow for this repo: `cargo fmt`,
`cargo clippy -D warnings` and `cargo test` on Linux, macOS and Windows.

It lives here, not in `.github/workflows/`, because the access token used
to push the daemon core does not have the `workflow` permission, and GitHub
refuses workflow files from such tokens. To turn CI on, a maintainer with that
permission runs:

```sh
mkdir -p .github/workflows && git mv docs/ci/ci.yml .github/workflows/ci.yml
```

Until then, run the same gate locally before pushing:

```sh
scripts/check.sh
```
