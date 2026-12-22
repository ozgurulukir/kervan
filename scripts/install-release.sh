#!/bin/bash
# Kervan prebuilt release installer (Linux/macOS) — #1278.
#
# Downloads the versioned server archive (`kervan-<ver>-<target>.tar.gz`:
# kervan-core, kervan-team, kervan-web, web/ui) and SHA256SUMS.txt from
# GitHub Releases, verifies the archive checksum, and only then installs:
# binaries atomically at mode 0755 into $KERVAN_HOME/bin (with .prev backups,
# mirroring scripts/install-binary.sh) plus symlinks in ~/.local/bin, and
# web/ui staged-and-swapped into $KERVAN_HOME/web/ui. No cargo or npm build
# is needed. Fails closed: a missing archive, a missing checksum entry, a
# checksum mismatch, or an unexpected archive layout installs nothing.
#
# This script is self-contained on purpose (no sibling scripts/ files): it
# must work when downloaded on its own. The TypeScript `kervan` CLI and the
# chat gateways are NOT in the archive — they stay source-installed via
# install.sh (Node/native patch dependencies).
#
# Usage: install-release.sh [--version <ver>]
#   --version accepts `2026.12.1` or `v2026.12.1`; default is the latest
#   release resolved through the GitHub API.
#
# Hermetic-test seams (never set in production): KERVAN_RELEASE_BASE_URL and
# KERVAN_RELEASE_API_URL may point at file:// URLs or local directories with
# the same layout as the real endpoints
# (<base>/download/<tag>/<asset>, an API JSON file with tag_name).
set -euo pipefail

if [ -z "${BASH_VERSION:-}" ]; then
  exec bash "$0" "$@"
fi

fail() {
  echo "install-release: error: $1" >&2
  exit 1
}

usage() {
  echo "usage: install-release.sh [--version <ver>]"
  echo "  --version <ver>   release to install (default: latest GitHub release)"
}

VERSION=""
while [ $# -gt 0 ]; do
  case "$1" in
    --version)
      [ $# -ge 2 ] || { echo "install-release: --version needs a value" >&2; exit 2; }
      VERSION="$2"; shift 2 ;;
    --version=*) VERSION="${1#--version=}"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "install-release: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
VERSION="${VERSION#v}"

for tool in curl tar; do
  command -v "$tool" >/dev/null 2>&1 || fail "required tool not found: $tool"
done

REPO_SLUG="${KERVAN_RELEASE_REPO:-ozgurulukir/kervan}"
BASE_URL="${KERVAN_RELEASE_BASE_URL:-https://github.com/$REPO_SLUG/releases}"
BASE_URL="${BASE_URL%/}"
API_URL="${KERVAN_RELEASE_API_URL:-https://api.github.com/repos/$REPO_SLUG/releases/latest}"

case "$(uname -s)" in
  Linux) os="linux" ;;
  Darwin) os="macos" ;;
  *) fail "unsupported OS '$(uname -s)' — on Windows use scripts/install-release.ps1" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch="x86_64" ;;
  arm64|aarch64) arch="aarch64" ;;
  *) fail "unsupported architecture '$(uname -m)'" ;;
esac
TARGET="${arch}-${os}"

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

download() {
  # $1 = URL or local path, $2 = destination file. Local paths and file://
  # URLs also work through curl, which keeps the test seam identical to the
  # production path. Any failure is fatal: unverified bytes never install.
  curl -fsSL -o "$2" "$1" || fail "download failed: $1 (no such release asset for target $TARGET? pin --version to a published release)"
}

if [ -z "$VERSION" ]; then
  download "$API_URL" "$WORKDIR/latest.json"
  VERSION="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\([^"]*\)".*/\1/p' "$WORKDIR/latest.json" | head -n 1)"
  [ -n "$VERSION" ] || fail "could not resolve the latest release tag from $API_URL; pin --version explicitly"
fi
TAG="v$VERSION"
ARCHIVE="kervan-$VERSION-$TARGET.tar.gz"

download "$BASE_URL/download/$TAG/$ARCHIVE" "$WORKDIR/$ARCHIVE"
download "$BASE_URL/download/$TAG/SHA256SUMS.txt" "$WORKDIR/SHA256SUMS.txt"

expected="$(awk -v f="$ARCHIVE" '{ n = $2; sub(/^\*/, "", n); if (n == f) print $1 }' "$WORKDIR/SHA256SUMS.txt")"
[ -n "$expected" ] || fail "SHA256SUMS.txt has no entry for $ARCHIVE — refusing to install unverified bytes"
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$WORKDIR/$ARCHIVE" | awk '{ print $1 }')"
else
  actual="$(shasum -a 256 "$WORKDIR/$ARCHIVE" | awk '{ print $1 }')"
fi
expected="$(printf '%s' "$expected" | tr '[:upper:]' '[:lower:]')"
actual="$(printf '%s' "$actual" | tr '[:upper:]' '[:lower:]')"
[ "$expected" = "$actual" ] || fail "checksum mismatch for $ARCHIVE (expected $expected, got $actual) — refusing to install"

listing="$(tar -tzf "$WORKDIR/$ARCHIVE")" || fail "$ARCHIVE is not a readable tar.gz archive"
printf '%s\n' "$listing" | while IFS= read -r entry; do
  case "$entry" in
    /*|..|../*|*/../*|*/..) echo "install-release: error: unsafe path in archive: $entry" >&2; exit 1 ;;
  esac
done || fail "archive contains an absolute or parent-relative path — refusing to extract"

EXTRACT="$WORKDIR/extract"
mkdir -p "$EXTRACT"
tar -xzf "$WORKDIR/$ARCHIVE" -C "$EXTRACT" || fail "failed to extract $ARCHIVE"
for bin in kervan-core kervan-team kervan-web; do
  [ -f "$EXTRACT/$bin" ] || fail "archive is missing $bin — refusing a partial install"
done
[ -f "$EXTRACT/web/ui/index.html" ] || fail "archive is missing web/ui/index.html — refusing a partial install"

INSTALL_DIR="${KERVAN_HOME:-$HOME/.kervan}"
BIN_DIR="${KERVAN_BIN_DIR:-$HOME/.local/bin}"
if [ -z "$INSTALL_DIR" ] || [[ "$INSTALL_DIR" != /* ]] || [ "$INSTALL_DIR" = "/" ] || [ "$INSTALL_DIR" = "$HOME" ]; then
  fail "KERVAN_HOME must be a non-empty absolute path other than '/' or '\$HOME', got: '$INSTALL_DIR'"
fi

install_binary() {
  local src="$1" dest="$2" dest_dir stage
  if [ -e "$dest" ] && [ ! -f "$dest" ]; then
    fail "refusing to overwrite non-regular file: $dest"
  fi
  dest_dir="$(dirname "$dest")"
  if [ ! -d "$dest_dir" ]; then
    mkdir -p "$dest_dir"
    chmod 0755 "$dest_dir"
  fi
  stage="${dest}.new"
  cp "$src" "$stage"
  chmod 0755 "$stage"
  if [ -f "$dest" ]; then
    cp -f "$dest" "${dest}.prev"
    chmod 0755 "${dest}.prev"
  fi
  mv -f "$stage" "$dest"
}

mkdir -p "$INSTALL_DIR/bin" "$BIN_DIR"
for bin in kervan-core kervan-team kervan-web; do
  install_binary "$EXTRACT/$bin" "$INSTALL_DIR/bin/$bin"
  ln -sf "$INSTALL_DIR/bin/$bin" "$BIN_DIR/$bin"
  echo "✓ $bin → $INSTALL_DIR/bin/ (symlink: $BIN_DIR/$bin)"
done

mkdir -p "$INSTALL_DIR/web"
UI_DEST="$INSTALL_DIR/web/ui"
UI_PREV="$INSTALL_DIR/web/.ui.prev"
UI_STAGE="$(mktemp -d "$INSTALL_DIR/web/.ui.stage.XXXXXX")"
cp -R "$EXTRACT/web/ui/." "$UI_STAGE/"
chmod -R go-w "$UI_STAGE" 2>/dev/null || true
if [ ! -f "$UI_STAGE/index.html" ]; then
  rm -rf "$UI_STAGE"
  fail "staged web/ui is missing index.html — refusing to swap it in"
fi
rm -rf "$UI_PREV"
if [ -d "$UI_DEST" ]; then
  mv "$UI_DEST" "$UI_PREV"
fi
if ! mv "$UI_STAGE" "$UI_DEST"; then
  if [ -d "$UI_PREV" ]; then mv "$UI_PREV" "$UI_DEST"; fi
  rm -rf "$UI_STAGE"
  fail "failed to move staged WebUI bundle into $UI_DEST"
fi
rm -rf "$UI_PREV"
echo "✓ WebUI bundle → $UI_DEST"

restart_hint="Restart any running kervan-core / kervan-web service to pick up this update."
if command -v pgrep >/dev/null 2>&1; then
  for bin in kervan-core kervan-web; do
    if pgrep -f "bin/$bin" >/dev/null 2>&1; then
      echo "⚠️  Detected a running $bin — restart it to pick up this update."
      restart_hint=""
    fi
  done
fi
[ -z "$restart_hint" ] || echo "ℹ️  $restart_hint"

echo ""
echo "Kervan $TAG ($TARGET) installed into $INSTALL_DIR"
echo "Note: the archive carries the daemon, team CLI and web gateway only."
echo "The 'kervan' chat CLI and chat gateways still install from source (install.sh)."
