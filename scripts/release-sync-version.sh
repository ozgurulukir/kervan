#!/usr/bin/env bash
# release-sync-version.sh — stamp the single-source version across the
# monorepo (see docs/RELEASE.md, "Version Policy").
#
# kervan-core/Cargo.toml is the ONE version source. This script reads it,
# stamps the kervan-web manifest, the root and every Node workspace manifest,
# and refreshes the root package-lock.json so npm and cargo agree. Idempotent:
# running it with no drift is a no-op.
#
# Modes:
#   (default)  stamp every manifest + the lockfile from the Cargo version
#   --check    verify-only: exit 1 if any manifest, or its matching
#              package-lock.json entry (root + every workspace), disagrees
#              with the Cargo version. Writes
#              nothing. CI runs this on every push/PR (#474) so version
#              drift is caught before a release job ever runs, not in it.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_TOML="$ROOT/kervan-core/Cargo.toml"

# First `version = "..."` inside the [package] table of a Rust manifest.
cargo_version() {
    awk '/^\[package\]/{inpkg=1; next} /^\[/{inpkg=0}
        inpkg && $1 == "version" {gsub(/"/, "", $3); print $3; exit}' "$1"
}

VERSION="$(cargo_version "$CARGO_TOML")"

if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "error: could not parse a semver/CalVer version from $CARGO_TOML (got: '$VERSION')" >&2
    exit 1
fi

MANIFESTS=(package.json ts-ipc/package.json gateways/telegram/package.json gateways/web/package.json gateways/feishu/package.json gateways/whatsapp/package.json)
# The second Rust crate mirrors the core version (#1229); core stays the source.
RUST_MANIFESTS=(kervan-web/Cargo.toml)
# Lockfile keys line up with MANIFESTS: "" is the root package, the rest are
# the workspace directories the stamping path rewrites too.
LOCK_KEYS=("" ts-ipc gateways/telegram gateways/web gateways/feishu gateways/whatsapp)
if [[ "${#LOCK_KEYS[@]}" -ne "${#MANIFESTS[@]}" ]]; then
    echo "error: LOCK_KEYS and MANIFESTS must stay the same length" >&2
    exit 1
fi

if [[ "${1:-}" == "--check" ]]; then
    drift=0
    for i in "${!MANIFESTS[@]}"; do
        manifest="${MANIFESTS[$i]}"
        key="${LOCK_KEYS[$i]}"
        pkg_version="$(jq -r '.version' "$ROOT/$manifest")"
        if [[ "$pkg_version" != "$VERSION" ]]; then
            echo "DRIFT: $manifest is $pkg_version, Cargo.toml is $VERSION" >&2
            drift=1
        fi
        # `// empty` keeps a missing/null version distinct from a real string;
        # `type` rejects numbers and objects whose text may look like a version.
        lock_type="$(jq -r --arg k "$key" '.packages[$k].version | type' "$ROOT/package-lock.json")"
        lock_version="$(jq -r --arg k "$key" '.packages[$k].version // empty' "$ROOT/package-lock.json")"
        if [[ "$lock_type" != "string" || "$lock_version" != "$VERSION" ]]; then
            echo "DRIFT: package-lock.json '$key' (from $manifest) is '$lock_version' (type $lock_type), Cargo.toml is $VERSION" >&2
            drift=1
        fi
    done
    for manifest in "${RUST_MANIFESTS[@]}"; do
        rust_version="$(cargo_version "$ROOT/$manifest")"
        if [[ "$rust_version" != "$VERSION" ]]; then
            echo "DRIFT: $manifest is $rust_version, Cargo.toml is $VERSION" >&2
            drift=1
        fi
    done
    if [[ "$drift" -eq 1 ]]; then
        echo "error: version drift detected — run scripts/release-sync-version.sh and commit all manifests + package-lock.json together." >&2
        exit 1
    fi
    echo "OK: all manifests and the lockfile agree with Cargo.toml ($VERSION)"
    exit 0
fi

echo "Syncing workspace manifests to $VERSION (source: kervan-core/Cargo.toml)"

# Stamp Rust manifests before touching npm: a manifest shape we cannot stamp
# must fail before the script reports success or rewrites the Node lockfile.
for manifest in "${RUST_MANIFESTS[@]}"; do
    if ! awk -v version="$VERSION" '
        /^\[package\]/ { inpkg=1; print; next }
        /^\[/ { inpkg=0 }
        inpkg && $1 == "version" && !stamped {
            print "version = \"" version "\""; stamped=1; next
        }
        { print }
        END { if (!stamped) exit 1 }
    ' "$ROOT/$manifest" > "$ROOT/$manifest.tmp"; then
        rm -f "$ROOT/$manifest.tmp"
        echo "error: could not stamp version in $manifest" >&2
        exit 1
    fi
    mv "$ROOT/$manifest.tmp" "$ROOT/$manifest"
    echo "  stamped $manifest"
done

for manifest in "${MANIFESTS[@]}"; do
    jq --arg v "$VERSION" '.version = $v' "$ROOT/$manifest" > "$ROOT/$manifest.tmp"
    mv "$ROOT/$manifest.tmp" "$ROOT/$manifest"
    echo "  stamped $manifest"
done

# Refresh the single Node lockfile so it records the stamped workspace
# versions (--ignore-scripts: npm 11 lifecycle gating, no build side effects).
(cd "$ROOT" && npm install --package-lock-only --ignore-scripts >/dev/null)

echo "Done. Commit Cargo.toml + manifests + package-lock.json together."
