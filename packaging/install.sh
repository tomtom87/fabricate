#!/bin/sh
# Headless Linux installer for Fabricate.
#
# Downloads a release tarball (or takes a local one via --from-archive),
# verifies its sha256 checksum, and installs the fabricated and
# fabricate-watchdog binaries into <prefix>/bin.
set -eu

PROG="install.sh"
DEFAULT_VERSION="0.0.1"
RELEASE_BASE="https://github.com/tomtom87/fabricate/releases/download"

usage() {
  cat <<EOF
Usage: $PROG [options]

Installs the Fabricate binaries (fabricated, fabricate-watchdog) into
<prefix>/bin after verifying the release tarball checksum.

Options:
  --version <v>         Release version to install (default: $DEFAULT_VERSION)
  --prefix <dir>        Installation prefix (default: \$HOME/.local)
  --from-archive <path> Use a local tarball instead of downloading
  --sha256 <hex>        Expected sha256 checksum of the tarball
  --dry-run             Print the release URL and install targets, then exit
  -h, --help            Show this help and exit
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
    err "neither sha256sum nor shasum is available; cannot verify checksum"
    exit 1
  fi
}

# Print the first whitespace-separated field of file $1 (a sha256 file).
sha_from_file() {
  sha=""
  # read returns non-zero on a final line without newline; the value is still set.
  read -r sha _ <"$1" || true
  if [ -z "$sha" ]; then
    err "cannot read checksum from $1"
    exit 1
  fi
  printf '%s\n' "$sha"
}

# Verify that file $1 has sha256 $2 (case-insensitive); exit non-zero on mismatch.
verify_sha() {
  actual="$(sha256_of "$1")"
  actual_lc="$(printf '%s' "$actual" | tr '[:upper:]' '[:lower:]')"
  expected_lc="$(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')"
  if [ "$actual_lc" != "$expected_lc" ]; then
    err "sha256 mismatch for $1"
    err "  expected: $2"
    err "  actual:   $actual"
    exit 1
  fi
  printf 'sha256 verified: %s\n' "$actual_lc"
}

# Download URL $1 to file $2 using curl or wget.
download() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    err "neither curl nor wget is available; cannot download $1"
    exit 1
  fi
}

version="$DEFAULT_VERSION"
prefix="${HOME:-.}/.local"
from_archive=""
expected_sha=""
dry_run=0

while [ $# -gt 0 ]; do
  case "$1" in
    --version)
      if [ $# -lt 2 ]; then
        err "--version requires a value"
        exit 2
      fi
      # Strip one leading `v` so `--version v0.2.0` and `--version 0.2.0`
      # address the same release tag and asset name.
      version="${2#v}"
      if [ -z "$version" ]; then
        err "--version must not be empty"
        exit 2
      fi
      shift 2
      ;;
    --prefix)
      if [ $# -lt 2 ]; then
        err "--prefix requires a value"
        exit 2
      fi
      # An empty prefix would install into /bin: refuse it.
      if [ -z "$2" ]; then
        err "--prefix must not be empty"
        exit 2
      fi
      prefix="$2"
      shift 2
      ;;
    --from-archive)
      if [ $# -lt 2 ]; then
        err "--from-archive requires a value"
        exit 2
      fi
      from_archive="$2"
      shift 2
      ;;
    --sha256)
      if [ $# -lt 2 ]; then
        err "--sha256 requires a value"
        exit 2
      fi
      expected_sha="$2"
      shift 2
      ;;
    --dry-run)
      dry_run=1
      shift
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

target="$(detect_target)"
url="$RELEASE_BASE/v$version/fabricate-$version-$target.tar.gz"

if [ "$dry_run" -eq 1 ]; then
  printf 'url: %s\n' "$url"
  printf 'target: %s\n' "$target"
  printf 'install: %s/bin/fabricated\n' "$prefix"
  printf 'install: %s/bin/fabricate-watchdog\n' "$prefix"
  exit 0
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

if [ -n "$from_archive" ]; then
  if [ ! -f "$from_archive" ]; then
    err "archive not found: $from_archive"
    exit 1
  fi
  archive="$from_archive"
else
  archive="$workdir/fabricate-$version-$target.tar.gz"
  printf 'downloading %s\n' "$url"
  download "$url" "$archive"
fi

if [ -n "$expected_sha" ]; then
  verify_sha "$archive" "$expected_sha"
elif [ -f "$archive.sha256" ]; then
  verify_sha "$archive" "$(sha_from_file "$archive.sha256")"
elif [ -z "$from_archive" ]; then
  sha_file="$workdir/fabricate-$version-$target.tar.gz.sha256"
  printf 'downloading %s.sha256\n' "$url"
  download "$url.sha256" "$sha_file"
  verify_sha "$archive" "$(sha_from_file "$sha_file")"
else
  err "no checksum available for $archive (pass --sha256 or provide $archive.sha256)"
  exit 1
fi

extract_dir="$workdir/extract"
mkdir -p "$extract_dir"
tar -xzf "$archive" -C "$extract_dir"

# Print the path of binary $1 found at the archive top level or one directory deep.
find_bin() {
  if [ -f "$extract_dir/$1" ]; then
    printf '%s\n' "$extract_dir/$1"
    return 0
  fi
  for dir in "$extract_dir"/*/; do
    if [ -f "$dir$1" ]; then
      printf '%s\n' "$dir$1"
      return 0
    fi
  done
  return 1
}

if ! bin_fabricated="$(find_bin fabricated)"; then
  err "fabricated not found in archive"
  exit 1
fi
if ! bin_watchdog="$(find_bin fabricate-watchdog)"; then
  err "fabricate-watchdog not found in archive"
  exit 1
fi

install_dir="$prefix/bin"
mkdir -p "$install_dir"

# Install $1 as $install_dir/$2 atomically: stage in a temp file, then
# rename over the target, so reinstalling over an existing (even running)
# binary succeeds cleanly.
install_one() {
  tmp="$install_dir/.$2.tmp.$$"
  cp "$1" "$tmp"
  chmod 0755 "$tmp"
  mv -f "$tmp" "$install_dir/$2"
}
install_one "$bin_fabricated" "fabricated"
install_one "$bin_watchdog" "fabricate-watchdog"

printf 'installed fabricated and fabricate-watchdog into %s\n' "$install_dir"
