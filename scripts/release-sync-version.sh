#!/usr/bin/env bash
# release-sync-version.sh — stamp the single-source version across the
# monorepo (see docs/operations/release-policy.md, "Version Policy").
#
# kervan-core/Cargo.toml is the ONE version source. This script reads it,
# stamps the sibling Rust manifests and the root Cargo.lock (all workspace
# crates), stamps kervan-desktop/tauri.conf.json with the MSI-safe two-digit
# year form (2026.12.2 -> 26.12.2), stamps the root and every Node workspace
# manifest, and refreshes the root package-lock.json for npm. Idempotent: no
# drift means no writes.
#
# Modes:
#   (default)  stamp every manifest, Cargo.lock and the Node lockfile from
#              the Cargo version
#   --check    verify-only: exit 1 if any manifest, the root Cargo.lock, or a
#              package-lock.json entry (root + every workspace) disagrees
#              with the Cargo version. Writes
#              nothing. CI runs this on every push/PR (#474) so version
#              drift is caught before a release job ever runs, not in it.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO_TOML="$ROOT/kervan-core/Cargo.toml"
CARGO_LOCK="$ROOT/Cargo.lock"

# First `version = "..."` inside the [package] table of a Rust manifest.
cargo_version() {
    awk '/^\[package\]/{inpkg=1; next} /^\[/{inpkg=0}
        inpkg && $1 == "version" {gsub(/"/, "", $3); print $3; exit}' "$1"
}

# Version of one workspace crate in the root Cargo.lock; empty when absent.
cargo_lock_version() {
    awk -v name="$1" '
        /^\[\[package\]\]/ { pkg = "" }
        /^name = / { pkg = $3; gsub(/"/, "", pkg); next }
        pkg == name && /^version = / { gsub(/"/, "", $3); print $3; exit }
    ' "$CARGO_LOCK"
}

VERSION="$(cargo_version "$CARGO_TOML")"

if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "error: could not parse a semver/CalVer version from $CARGO_TOML (got: '$VERSION')" >&2
    exit 1
fi

# WiX/MSI rejects a major component > 255, so 4-digit CalVer years drop the
# century (2026.12.2 -> 26.12.2); smaller semver majors (e.g. 1.2.3) pass through.
IFS='.' read -r V_MAJOR V_MINOR V_PATCH <<< "$VERSION"
if (( 10#$V_MAJOR > 255 )); then
    TAURI_VERSION="$((10#$V_MAJOR % 100)).$V_MINOR.$V_PATCH"
else
    TAURI_VERSION="$VERSION"
fi

if [[ ! -f "$CARGO_LOCK" ]]; then
    echo "error: missing root Cargo.lock: $CARGO_LOCK" >&2
    exit 1
fi

MANIFESTS=(package.json ts-ipc/package.json gateways/telegram/package.json gateways/web/package.json gateways/feishu/package.json gateways/whatsapp/package.json ui/package.json)
# Sibling Rust crates mirror the core version (#1229, #1240); core stays the source.
RUST_MANIFESTS=(kervan-web/Cargo.toml kervan-desktop/Cargo.toml)
LOCK_CRATES=(kervan-core kervan-web kervan-desktop)
TAURI_CONF="kervan-desktop/tauri.conf.json"
# Lockfile keys line up with MANIFESTS: "" is the root package, the rest are
# the workspace directories the stamping path rewrites too.
LOCK_KEYS=("" ts-ipc gateways/telegram gateways/web gateways/feishu gateways/whatsapp ui)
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
    # --locked gates read the root Cargo.lock, so a stale crate version there
    # breaks the release flow even when every manifest agrees (#1254).
    for crate in "${LOCK_CRATES[@]}"; do
        lock_version="$(cargo_lock_version "$crate")"
        if [[ "$lock_version" != "$VERSION" ]]; then
            echo "DRIFT: Cargo.lock '$crate' is '$lock_version', Cargo.toml is $VERSION" >&2
            drift=1
        fi
    done
    tauri_version="$(jq -r '.version // empty' "$ROOT/$TAURI_CONF")"
    if [[ "$tauri_version" != "$TAURI_VERSION" ]]; then
        echo "DRIFT: $TAURI_CONF is '$tauri_version', expected $TAURI_VERSION (from Cargo.toml $VERSION)" >&2
        drift=1
    fi
    if [[ "$drift" -eq 1 ]]; then
        echo "error: version drift detected — run scripts/release-sync-version.sh and commit Cargo.toml, Cargo.lock, manifests and package-lock.json together." >&2
        exit 1
    fi
    echo "OK: all manifests, Cargo.lock and package-lock.json agree with Cargo.toml ($VERSION)"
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

# Cargo.lock pins both workspace crates by version; --locked gates refuse a
# stale lockfile, so stamp it here rather than leaving a false-green --check.
for crate in "${LOCK_CRATES[@]}"; do
    if ! awk -v name="$crate" -v version="$VERSION" '
        /^\[\[package\]\]/ { pkg = ""; print; next }
        /^name = / { pkg = $3; gsub(/"/, "", pkg); print; next }
        pkg == name && /^version = / && !stamped {
            print "version = \"" version "\""; stamped = 1; next
        }
        { print }
        END { if (!stamped) exit 1 }
    ' "$CARGO_LOCK" > "$CARGO_LOCK.tmp"; then
        rm -f "$CARGO_LOCK.tmp"
        echo "error: could not stamp $crate in Cargo.lock" >&2
        exit 1
    fi
    mv "$CARGO_LOCK.tmp" "$CARGO_LOCK"
    echo "  stamped Cargo.lock ($crate)"
done

for manifest in "${MANIFESTS[@]}"; do
    jq --arg v "$VERSION" '.version = $v' "$ROOT/$manifest" > "$ROOT/$manifest.tmp"
    mv "$ROOT/$manifest.tmp" "$ROOT/$manifest"
    echo "  stamped $manifest"
done

jq --arg v "$TAURI_VERSION" '.version = $v' "$ROOT/$TAURI_CONF" > "$ROOT/$TAURI_CONF.tmp"
mv "$ROOT/$TAURI_CONF.tmp" "$ROOT/$TAURI_CONF"
echo "  stamped $TAURI_CONF ($TAURI_VERSION)"

# Refresh the single Node lockfile's shape (--ignore-scripts: npm 11 lifecycle
# gating, no build side effects). npm 10/11 keep existing workspace versions
# when only package.json changes, so stamp them explicitly afterwards or
# --check reports drift immediately after a successful stamp (#1254 review).
(cd "$ROOT" && npm install --package-lock-only --ignore-scripts >/dev/null)
for key in "${LOCK_KEYS[@]}"; do
    jq --arg k "$key" --arg v "$VERSION" '
        if .packages[$k] then .packages[$k].version = $v else . end
    ' "$ROOT/package-lock.json" > "$ROOT/package-lock.json.tmp"
    mv "$ROOT/package-lock.json.tmp" "$ROOT/package-lock.json"
done
jq --arg v "$VERSION" '.version = $v' "$ROOT/package-lock.json" > "$ROOT/package-lock.json.tmp"
mv "$ROOT/package-lock.json.tmp" "$ROOT/package-lock.json"
echo "  stamped package-lock.json"

echo "Done. Commit Cargo.toml, Cargo.lock, manifests and package-lock.json together."
