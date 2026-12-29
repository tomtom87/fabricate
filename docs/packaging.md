# Packaging and distribution

Status (29 December 2026): `tomtom87/fabricate` is public, and v0.3.1 is
released with Linux and Windows CLI archives, checksums, and Linux desktop
bundles on the
[v0.3.1 release](https://github.com/tomtom87/fabricate/releases/tag/v0.3.1).
macOS builds, macOS and Windows desktop bundles, and the Homebrew tap are
not published yet. See [PLAN.md](PLAN.md) section 8.

## Release archive layout

Every channel installs the same two binaries:

- `fabricated`, the daemon and CLI.
- `fabricate-watchdog`, the outside watchdog (docs/watchdog.md) as its own
  binary. It takes the same `--config` / `--project` flags and watchdog
  flags as `fabricated ... watchdog` and gives the same output and exit
  codes, because both call one shared command in the daemon library.

`packaging/build-release-tarball.sh` builds the archive from binaries that
are already built:

```sh
cargo build --release --workspace --locked
packaging/build-release-tarball.sh            # defaults: target/release, version 0.0.1, dist/
```

Options: `--bin-dir <dir>`, `--version <v>`, `--target <triple>`,
`--out-dir <dir>`. It writes
`<out-dir>/fabricate-<version>-<target>.tar.gz` and a
`fabricate-<version>-<target>.tar.gz.sha256` sidecar. The archive holds one
top-level directory `fabricate-<version>-<target>/` with `fabricated`,
`fabricate-watchdog`, `LICENSE` and `README.md`. `<target>` is a Rust
target triple, for example `x86_64-unknown-linux-gnu`.

## Headless Linux: install script

`packaging/install.sh` is portable POSIX `sh`. The v0.3.1 release does not
attach `install.sh`, so run the script from a clone:

```sh
sh packaging/install.sh --version 0.3.1
```

Options:

| Option | Meaning |
|---|---|
| `--version <v>` | Release version (default `0.0.1`) |
| `--prefix <dir>` | Install prefix (default `$HOME/.local`); binaries go to `<prefix>/bin` with mode 0755 |
| `--from-archive <path>` | Install from a local tarball (offline or testing) |
| `--sha256 <hex>` | Expected checksum of the tarball |
| `--dry-run` | Print the download URL, target and install paths; no network, nothing written |

Only Linux on `x86_64`/`amd64` or `aarch64`/`arm64` is supported; any
other OS or architecture exits with an error. The checksum is verified before
anything is extracted: from `--sha256`, else from a `.sha256` file next to
a local archive, else by downloading `<url>.sha256`. If no checksum is
available, the install fails. A mismatch exits non-zero and installs nothing.

## cargo-binstall

`crates/fabricate-daemon/Cargo.toml` has `[package.metadata.binstall]`
pointing at `{ repo }/releases/download/v{ version }/fabricate-{ version }-{ target }.tar.gz`,
the same naming as the archive builder, with the binaries under
`fabricate-{ version }-{ target }/`.

## macOS: Homebrew tap template

`packaging/homebrew/fabricate.rb.tmpl` is a formula template (MIT licence)
with placeholders `{{VERSION}}`, `{{URL_ARM64}}`, `{{SHA256_ARM64}}`,
`{{URL_X86_64}}` and `{{SHA256_X86_64}}`. It installs both binaries and
its `test do` block runs `fabricated --help`. No tap exists yet.

## Linux desktop: Tauri bundles

`apps/desktop/src-tauri/tauri.conf.json` sets `bundle.active: true` with
targets `deb`, `rpm` and `appimage`, MIT licence, category
`DeveloperTool`, descriptions, and `.deb`/`.rpm` dependencies on
WebKitGTK 4.1 and GTK 3. Bundles are produced with the Tauri CLI
(`cargo tauri build`) on a machine with the bundler tools; a plain
`cargo build --release` does not bundle. The Linux `.deb`, `.rpm` and
`.AppImage` bundles are published on the v0.3.1 release.

## Tests

`crates/fabricate-daemon/tests/packaging.rs` and
`packaging_watchdog_bin.rs` check script syntax, the dry run, a full
build-and-install round trip with real and dummy binaries, checksum
rejection, unsupported architectures, the Tauri bundle config, the Homebrew
template, the binstall metadata, and that `fabricate-watchdog` matches
`fabricated ... watchdog`.
