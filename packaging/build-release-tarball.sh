#!/bin/sh
# Build a Fabricate release tarball (plus its .sha256 sidecar file) from
# already-built binaries. The result is ready to attach to a GitHub release.
set -eu

PROG="build-release-tarball.sh"
DEFAULT_VERSION="0.0.1"

usage() {
  cat <<EOF
Usage: $PROG [options]

Stages fabricated, fabricate-watchdog, LICENSE and README.md into
fabricate-<version>-<target>/ and writes
<out-dir>/fabricate-<version>-<target>.tar.gz plus a .sha256 sidecar file.

Options:
  --bin-dir <dir>   Directory containing fabricated and fabricate-watchdog
                    (default: target/release, relative to the repo root)
  --version <v>     Release version (default: $DEFAULT_VERSION)
  --target <triple> Target triple (default: detected from uname)
  --out-dir <dir>   Output directory (default: dist, relative to the repo root)
  -h, --help        Show this help and exit
EOF
}

err() {
  printf '%s: %s\n' "$PROG" "$*" >&2
}

# Print the rust target triple for this machine, or exit non-zero.
detect_target() {
  os="$(uname -s)"
  if [ "$os" != "Linux" ]; then
    err "unsupported OS: $os (only Linux is supported)"
    exit 1
  fi
  arch="$(uname -m)"
  case "$arch" in
    x86_64 | amd64) printf '%s\n' "x86_64-unknown-linux-gnu" ;;
    aarch64 | arm64) printf '%s\n' "aarch64-unknown-linux-gnu" ;;
    *)
      err "unsupported architecture: $arch (supported: x86_64, aarch64)"
      exit 1
      ;;
  esac
}

# Print the sha256 hex digest of file $1.
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    err "neither sha256sum nor shasum is available; cannot compute checksum"
    exit 1
  fi
}

# Print $1 as an absolute path, resolving relative paths against the repo root.
abs_path() {
  case "$1" in
    /*) printf '%s\n' "$1" ;;
    *) printf '%s/%s\n' "$repo_root" "$1" ;;
  esac
}

repo_root="$(cd "$(dirname "$0")/.." && pwd)"

bin_dir="target/release"
version="$DEFAULT_VERSION"
target=""
out_dir="dist"

while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir)
      if [ $# -lt 2 ]; then
        err "--bin-dir requires a value"
        exit 2
      fi
      bin_dir="$2"
      shift 2
      ;;
    --version)
      if [ $# -lt 2 ]; then
        err "--version requires a value"
        exit 2
      fi
      version="$2"
      shift 2
      ;;
    --target)
      if [ $# -lt 2 ]; then
        err "--target requires a value"
        exit 2
      fi
      target="$2"
      shift 2
      ;;
    --out-dir)
      if [ $# -lt 2 ]; then
        err "--out-dir requires a value"
        exit 2
      fi
      out_dir="$2"
      shift 2
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      err "unknown option: $1"
      usage >&2
      exit 2
      ;;
  esac
done

if [ -z "$target" ]; then
  target="$(detect_target)"
fi
bin_dir="$(abs_path "$bin_dir")"
out_dir="$(abs_path "$out_dir")"

for required in fabricated fabricate-watchdog; do
  if [ ! -f "$bin_dir/$required" ]; then
    err "missing $bin_dir/$required (build the release binaries first)"
    exit 1
  fi
done

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

stage="$workdir/fabricate-$version-$target"
mkdir -p "$stage"
cp "$bin_dir/fabricated" "$stage/fabricated"
cp "$bin_dir/fabricate-watchdog" "$stage/fabricate-watchdog"
cp "$repo_root/LICENSE" "$stage/LICENSE"
cp "$repo_root/README.md" "$stage/README.md"

mkdir -p "$out_dir"
tarball="$out_dir/fabricate-$version-$target.tar.gz"
tar -czf "$tarball" -C "$workdir" "fabricate-$version-$target"

sha="$(sha256_of "$tarball")"
printf '%s  %s\n' "$sha" "fabricate-$version-$target.tar.gz" >"$tarball.sha256"

printf '%s\n' "$tarball"
