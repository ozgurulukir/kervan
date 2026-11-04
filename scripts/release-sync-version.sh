#!/usr/bin/env bash
# release-sync-version.sh — stamp the single-source version across the
# monorepo (see docs/RELEASE.md, "Version Policy").
#
# kervan-core/Cargo.toml is the ONE version source. This script reads it,
# stamps the root and every Node workspace manifest, and refreshes the root
# package-lock.json so npm and cargo agree. Idempotent: running it with no
# drift is a no-op.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_TOML="$ROOT/kervan-core/Cargo.toml"

# First `version = "..."` inside the [package] table.
VERSION="$(awk '/^\[package\]/{inpkg=1; next} /^\[/{inpkg=0}
    inpkg && $1 == "version" {gsub(/"/, "", $3); print $3; exit}' "$CARGO_TOML")"

if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "error: could not parse a semver/CalVer version from $CARGO_TOML (got: '$VERSION')" >&2
    exit 1
fi

echo "Syncing workspace manifests to $VERSION (source: kervan-core/Cargo.toml)"

for manifest in package.json ts-ipc/package.json gateways/*/package.json; do
    jq --arg v "$VERSION" '.version = $v' "$ROOT/$manifest" > "$ROOT/$manifest.tmp"
    mv "$ROOT/$manifest.tmp" "$ROOT/$manifest"
    echo "  stamped $manifest"
done

# Refresh the single Node lockfile so it records the stamped workspace
# versions (--ignore-scripts: npm 11 lifecycle gating, no build side effects).
(cd "$ROOT" && npm install --package-lock-only --ignore-scripts >/dev/null)

echo "Done. Commit Cargo.toml + manifests + package-lock.json together."
