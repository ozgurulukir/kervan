#!/usr/bin/env bash
# release-sync-version.sh — stamp the single-source version across the
# monorepo (see docs/RELEASE.md, "Version Policy").
#
# kervan-core/Cargo.toml is the ONE version source. This script reads it,
# stamps the root and every Node workspace manifest, and refreshes the root
# package-lock.json so npm and cargo agree. Idempotent: running it with no
# drift is a no-op.
#
# Modes:
#   (default)  stamp every manifest + the lockfile from the Cargo version
#   --check    verify-only: exit 1 if any manifest (or the lockfile's root
#              package version) disagrees with the Cargo version. Writes
#              nothing. CI runs this on every push/PR (#474) so version
#              drift is caught before a release job ever runs, not in it.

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

MANIFESTS=(package.json ts-ipc/package.json gateways/telegram/package.json gateways/web/package.json gateways/feishu/package.json gateways/whatsapp/package.json)

if [[ "${1:-}" == "--check" ]]; then
    drift=0
    for manifest in "${MANIFESTS[@]}"; do
        pkg_version="$(jq -r '.version' "$ROOT/$manifest")"
        if [[ "$pkg_version" != "$VERSION" ]]; then
            echo "DRIFT: $manifest is $pkg_version, Cargo.toml is $VERSION" >&2
            drift=1
        fi
    done
    lock_version="$(jq -r '.packages[""].version // ""' "$ROOT/package-lock.json")"
    if [[ -n "$lock_version" && "$lock_version" != "$VERSION" ]]; then
        echo "DRIFT: package-lock.json root package is $lock_version, Cargo.toml is $VERSION" >&2
        drift=1
    fi
    if [[ "$drift" -eq 1 ]]; then
        echo "error: version drift detected — run scripts/release-sync-version.sh and commit all manifests + package-lock.json together." >&2
        exit 1
    fi
    echo "OK: all manifests and the lockfile agree with Cargo.toml ($VERSION)"
    exit 0
fi

echo "Syncing workspace manifests to $VERSION (source: kervan-core/Cargo.toml)"

for manifest in "${MANIFESTS[@]}"; do
    jq --arg v "$VERSION" '.version = $v' "$ROOT/$manifest" > "$ROOT/$manifest.tmp"
    mv "$ROOT/$manifest.tmp" "$ROOT/$manifest"
    echo "  stamped $manifest"
done

# Refresh the single Node lockfile so it records the stamped workspace
# versions (--ignore-scripts: npm 11 lifecycle gating, no build side effects).
(cd "$ROOT" && npm install --package-lock-only --ignore-scripts >/dev/null)

echo "Done. Commit Cargo.toml + manifests + package-lock.json together."
