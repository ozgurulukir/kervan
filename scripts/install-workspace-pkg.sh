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

# `$REL` names the destination directory; `..` or an absolute path would let the
# prune walk out of $KERVAN_HOME (the same trap install.sh already guards on the
# root itself).
case "$REL" in
  "" | /* | *..*) echo "install-workspace-pkg: refusing REL '$REL'" >&2; exit 1 ;;
esac

# Prune mode comes from install.sh via the env (#778). A direct invocation
# (the hermetic helper tests) sees the defaults: a normal, deleting prune.
DRY_RUN="${KERVAN_INSTALL_DRY_RUN:-0}"
NO_PRUNE="${KERVAN_INSTALL_NO_PRUNE:-0}"
COUNTS_FILE="${KERVAN_PRUNE_COUNTS_FILE:-}"

SRC="$REPO_DIR/$REL"
DST="$INSTALL_DIR/$REL"
[ -d "$SRC" ] || exit 0
[ -L "$DST" ] && { rm -f "$DST" || echo "⚠️  could not unlink $DST" >&2; }
mkdir -p "$DST"

# The manifest is written from a subshell that `cd`s into the source tree, so
# it must be an absolute path: a relative TMPDIR would send the writes into the
# repo and leave the manifest empty here, which turns the prune into "delete
# every installed source file". The explicit template is also what BSD/macOS
# `mktemp` requires — it rejects a bare call.
TMP_BASE="${TMPDIR:-/tmp}"
case "$TMP_BASE" in /*) ;; *) TMP_BASE=/tmp ;; esac
MANIFEST="$(mktemp "$TMP_BASE/kervan-manifest.XXXXXXXXXX")"
# Installed before the second temp file exists, so a failure there cannot leak
# the first one.
trap 'rm -f "${MANIFEST:-}" "${EXISTING:-}"' EXIT
EXISTING="$(mktemp "$TMP_BASE/kervan-existing.XXXXXXXXXX")"
# The signal handler must terminate. Cleaning up and returning would resume the
# loop with no manifest: every membership test would fail and the prune would
# delete the install set itself, then report success.
trap 'exit 130' INT TERM HUP

# Sources, subdirectories preserved (cli, gateway, protocol, tui, src, …), test
# files and build artifacts excluded.
# The walk's failure is fatal: a `cd` or `find` error would otherwise present as
# "this package has no sources" and let the prune delete the installed ones.
if ! SOURCES="$(cd "$SRC" && find . -type f \
  \( -name "*.ts" -o -name "*.tsx" \) \
  ! -name "*.test.ts" ! -name "*.test.tsx" \
  ! -path "*/node_modules/*" ! -path "*/dist/*")"; then
  echo "install-workspace-pkg: cannot enumerate sources in $SRC" >&2
  exit 1
fi
COPIED=0
while IFS= read -r f; do
  [ -n "$f" ] || continue
  printf '%s\n' "${f#./}" >>"$MANIFEST"
  mkdir -p "$DST/$(dirname "$f")"
  cp "$SRC/$f" "$DST/$f"
  COPIED=$((COPIED + 1))
done <<<"$SOURCES"

# Installed wholesale, so the manifest takes whatever the source tree holds:
# web static assets, gateway install hooks, patch-package patches.
for sub in public scripts patches; do
  [ -d "$SRC/$sub" ] || continue
  (cd "$SRC" && find "$sub" \( -type f -o -type l \)) >>"$MANIFEST"
  mkdir -p "$DST/$sub" && cp -r "$SRC/$sub/." "$DST/$sub/"
done

# dist bundle directory — always cleared first, so neither an older build nor a
# dist the repo has stopped shipping survives: the generated launcher prefers
# `ts-ipc/dist/kervan.mjs` when it exists, so a retired bundle would keep being
# executed against freshly-copied sources.
rm -rf "$DST/dist" 2>/dev/null ||
  echo "⚠️  could not clear $DST/dist — an old bundle may still run" >&2
if [ -d "$SRC/dist" ]; then
  mkdir -p "$DST/dist" && cp -r "$SRC/dist/." "$DST/dist/"
fi

# Package metadata: the mini workspace root resolves workspaces through it.
for meta in package.json tsconfig.json; do
  [ -f "$SRC/$meta" ] || continue
  printf '%s\n' "$meta" >>"$MANIFEST"
  cp "$SRC/$meta" "$DST/"
done

# Prune deployed-only files. Two subtrees are outside the install set and left
# alone: node_modules, whose per-workspace tree is deleted and re-mirrored by
# install-ts-deps.sh on every install, and dist, which was rebuilt above. Both
# are skipped by literal prefix rather than by `find -path`, whose glob syntax a
# `[` or `*` in KERVAN_HOME would defeat.
if [ ! -s "$MANIFEST" ] && [ -n "$(ls -A "$DST")" ]; then
  echo "install-workspace-pkg: install set for $REL is empty while $DST is not;" \
    "refusing to prune it (copied $COPIED source file(s))" >&2
  exit 1
fi

PRUNED=0
STUCK=0
UNSEEN=0
WOULD=0
if ! find "$DST" \( -type f -o -type l \) -print0 >"$EXISTING"; then
  UNSEEN=1
  echo "⚠️  could not enumerate all of $DST — some stale files may remain" >&2
fi
while IFS= read -r -d '' abs; do
  leftover="${abs#"$DST"/}"
  case "$leftover" in
    node_modules/* | dist/*) continue ;;
  esac
  grep -qxF -- "$leftover" "$MANIFEST" && continue
  WOULD=$((WOULD + 1))
  # --no-prune is a census: count what would go, change nothing (#778).
  if [ "$NO_PRUNE" -eq 1 ]; then continue; fi
  # --dry-run reports each removal but leaves the file in place (#778).
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "  pruned stale $REL/$leftover (dry run)"
    continue
  fi
  # A leftover that cannot be removed is warned about, not fatal: aborting here
  # would fail the whole install over a file master never touched either, and
  # the previous install's tree is still the better state to be in.
  if rm -f -- "$abs" 2>/dev/null; then
    PRUNED=$((PRUNED + 1))
    echo "  pruned stale $REL/$leftover"
  else
    STUCK=$((STUCK + 1))
    echo "⚠️  could not remove $REL/$leftover — fix its ownership/mode and re-run" >&2
  fi
done <"$EXISTING"

# Directories the prune emptied go too, deepest first, so a package cannot
# accumulate dead directory shells. `*/node_modules/*` carries no user data, so
# the pattern is safe to use here even though `$DST` may contain glob
# metacharacters. Best effort by design: nothing depends on an empty directory.
if [ "$DRY_RUN" -ne 1 ] && [ "$NO_PRUNE" -ne 1 ]; then
  find "$DST" -mindepth 1 -type d -empty ! -path '*/node_modules/*' \
    -delete 2>/dev/null || true
fi

# Machine-readable contribution to the final banner (#778): never parse the
# human-facing summary above for this. In dry-run/no-prune mode the reported
# count is the census, not the (zero) number of actual removals.
REPORTED=$PRUNED
if [ "$DRY_RUN" -eq 1 ] || [ "$NO_PRUNE" -eq 1 ]; then REPORTED=$WOULD; fi
if [ -n "$COUNTS_FILE" ]; then
  printf 'files=%s gateways=0 stuck=%s unreadable=%s\n' \
    "$REPORTED" "$STUCK" "$UNSEEN" >>"$COUNTS_FILE"
fi

# One detail string for every mode: a census must not hide an unreadable
# subtree just because no removal was attempted (#778).
detail=""
[ "$STUCK" -gt 0 ] && detail="$STUCK could not be removed"
[ "$UNSEEN" -eq 1 ] && detail="${detail:+$detail, }some paths unreadable"
[ -n "$detail" ] && detail=", $detail"

if [ "$NO_PRUNE" -eq 1 ]; then
  echo "✓ $REL → $DST (skipped $WOULD stale file(s)$detail)"
elif [ "$DRY_RUN" -eq 1 ]; then
  echo "✓ $REL → $DST (dry run: $WOULD stale file(s) would be pruned$detail)"
elif [ -n "$detail" ]; then
  echo "✓ $REL → $DST (pruned $PRUNED stale file(s)$detail)"
elif [ "$PRUNED" -gt 0 ]; then
  echo "✓ $REL → $DST (pruned $PRUNED stale file(s))"
else
  echo "✓ $REL → $DST"
fi
