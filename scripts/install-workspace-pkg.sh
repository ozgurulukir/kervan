#!/usr/bin/env bash
# Install one workspace package into $KERVAN_HOME, then prune what the repo no
# longer ships (#773).
#
#   install-workspace-pkg.sh <repo-root> <install-dir> <rel>
#
# Copy and prune live in one file on purpose: the "install set" below must be
# the same list that drives the copy, or the prune quietly eats files the copy
# still writes. A destination built by `cp`/`cp -r` only ever merges, so a file
# deleted upstream would survive every future install — and a surviving *module*
# is not inert: ESM/TS resolution never consults the repo, so a stale copy can
# satisfy an import the repo has already deleted and boot fine, turning a
# half-deploy into a false green. Note that `install.sh` keeps its call sites,
# this script holds the rules; `scripts/install-launchers.test.mjs` boots the
# real installer end to end to prove them.
set -euo pipefail

REPO_DIR="$1"
INSTALL_DIR="$2"
REL="$3"

SRC="$REPO_DIR/$REL"
DST="$INSTALL_DIR/$REL"
[ -d "$SRC" ] || exit 0
[ -L "$DST" ] && rm -f "$DST"
mkdir -p "$DST"

MANIFEST="$(mktemp)"
trap 'rm -f "$MANIFEST"' EXIT

# Sources, subdirectories preserved (cli, gateway, protocol, tui, src, …), test
# files and build artifacts excluded.
(
  cd "$SRC"
  find . -type f \( -name "*.ts" -o -name "*.tsx" -o -name "*.d.ts" \) \
    ! -name "*.test.ts" ! -name "*.test.tsx" \
    ! -path "*/node_modules/*" ! -path "*/dist/*" | while IFS= read -r f; do
      printf '%s\n' "${f#./}" >>"$MANIFEST"
      mkdir -p "$DST/$(dirname "$f")"
      cp "$f" "$DST/$f"
    done
)

# Installed wholesale, so the manifest takes whatever the source tree holds:
# web static assets, gateway install hooks, patch-package patches.
for sub in public scripts patches; do
  [ -d "$SRC/$sub" ] || continue
  (cd "$SRC" && find "$sub" \( -type f -o -type l \)) >>"$MANIFEST"
  mkdir -p "$DST/$sub" && cp -r "$SRC/$sub/." "$DST/$sub/"
done

# dist bundle directory — cleared before copy so stale artifacts from older
# builds (e.g. pre-rebrand outfiles) never persist on the destination.
if [ -d "$SRC/dist" ]; then
  rm -rf "$DST/dist"
  mkdir -p "$DST/dist" && cp -r "$SRC/dist/." "$DST/dist/"
fi

# Package metadata: the mini workspace root resolves workspaces through it.
for meta in package.json tsconfig.json; do
  [ -f "$SRC/$meta" ] || continue
  printf '%s\n' "$meta" >>"$MANIFEST"
  cp "$SRC/$meta" "$DST/"
done

# Prune deployed-only files. node_modules is the shared hoisted tree (removed
# here, mirrored by install-ts-deps.sh) and dist is rebuilt above, so both sit
# outside the install set by design.
PRUNED=0
while IFS= read -r abs; do
  leftover="${abs#"$DST"/}"
  if ! grep -qxF -- "$leftover" "$MANIFEST"; then
    rm -f -- "$abs"
    PRUNED=$((PRUNED + 1))
    echo "  pruned stale $REL/$leftover"
  fi
done < <(find "$DST" \( -type f -o -type l \) \
  ! -path "$DST/node_modules/*" ! -path "$DST/dist/*")

# Directories the prune emptied go too, deepest first, so a package cannot
# accumulate dead directory shells.
find "$DST" -mindepth 1 -type d -empty \
  ! -path "$DST/node_modules" ! -path "$DST/node_modules/*" \
  -delete 2>/dev/null || true

# Dependencies are NOT installed per package: the destination is a mini
# workspace root and shares one hoisted node_modules (installed by install.sh).
rm -rf "$DST/node_modules"

if [ "$PRUNED" -gt 0 ]; then
  echo "✓ $REL → $DST (pruned $PRUNED stale file(s))"
else
  echo "✓ $REL → $DST"
fi
