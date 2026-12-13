#!/bin/bash
# Installs the destination workspace's dependencies (#743).
#
# Called by install.sh once the workspace sources are in place:
#   install-ts-deps.sh <repo dir> <install dir> <force deps: 0|1> [entry...]
#
# The destination is a mini workspace root: package.json + package-lock.json
# copied from the repo, one hoisted node_modules, and the workspace symlinks
# (`node_modules/kervan-web -> ../gateways/web`) that npm would have created.
#
# npm's hoisting is not total. Dependencies it cannot hoist live in the owning
# workspace's own node_modules (e.g. the gateways' @types/undici trees and
# web's jsdom, pinned by the lockfile at `gateways/*/node_modules/*`).
# Mirroring only the root tree therefore deploys entries whose imports cannot
# resolve, which is invisible until a launcher runs (the #743 failure class).
# Every workspace tree is mirrored, and the install then fails loudly if any
# launcher entry still cannot resolve a package it imports.
set -euo pipefail

REPO_DIR="${1:?usage: install-ts-deps.sh <repo dir> <install dir> <force:0|1> [entry...]}"
INSTALL_DIR="${2:?usage: install-ts-deps.sh <repo dir> <install dir> <force:0|1> [entry...]}"
FORCE_DEPS="${3:-0}"
shift 3
ENTRIES=("$@")

# "<workspace dir>:<package name its node_modules symlink uses>"
WORKSPACES=(
  "ts-ipc:kervan-ipc"
  "gateways/telegram:kervan-telegram"
  "gateways/web:kervan-web"
  "gateways/feishu:kervan-feishu"
  "gateways/whatsapp:kervan-whatsapp"
)

# Stale when the root tree is absent, when the lockfile moved, when asked, or
# when a workspace tree the repo has is missing from the destination — the last
# case is what a pre-#743 install looks like, and it used to be invisible.
DEST_DEPS_STALE=0
if [ ! -d "$INSTALL_DIR/node_modules" ]; then
  DEST_DEPS_STALE=1
elif ! cmp -s "$REPO_DIR/package-lock.json" "$INSTALL_DIR/package-lock.json"; then
  DEST_DEPS_STALE=1
fi
if [ "$FORCE_DEPS" -eq 1 ]; then
  DEST_DEPS_STALE=1
fi
for spec in "${WORKSPACES[@]}"; do
  rel="${spec%%:*}"
  if [ -d "$REPO_DIR/$rel/node_modules" ] && [ ! -d "$INSTALL_DIR/$rel/node_modules" ]; then
    DEST_DEPS_STALE=1
  fi
done

cp "$REPO_DIR/package.json" "$INSTALL_DIR/package.json"
cp "$REPO_DIR/package-lock.json" "$INSTALL_DIR/package-lock.json"
if [ -f "$REPO_DIR/tsconfig.base.json" ]; then
  cp "$REPO_DIR/tsconfig.base.json" "$INSTALL_DIR/tsconfig.base.json"
fi

if [ "$DEST_DEPS_STALE" -eq 1 ]; then
  echo "📦 Installing destination workspace dependencies..."
  rm -rf "$INSTALL_DIR/node_modules"
  # cp -RP preserves the relative workspace symlinks inside node_modules.
  cp -RP "$REPO_DIR/node_modules" "$INSTALL_DIR/node_modules" 2>/dev/null \
    || (cd "$INSTALL_DIR" && npm ci --include=dev --prefer-offline --no-audit --no-fund --silent)
fi

# Mirror each workspace's own tree. Cheap (the web gateway's jsdom tree is the largest) and idempotent,
# so it runs even when the hoisted tree was considered fresh: a destination
# installed by an older script has no nested trees at all.
for spec in "${WORKSPACES[@]}"; do
  rel="${spec%%:*}"
  pkg="${spec##*:}"
  if [ -d "$REPO_DIR/$rel/node_modules" ]; then
    rm -rf "$INSTALL_DIR/$rel/node_modules"
    cp -RP "$REPO_DIR/$rel/node_modules" "$INSTALL_DIR/$rel/node_modules"
  else
    rm -rf "$INSTALL_DIR/$rel/node_modules"
  fi
  # Workspace symlinks point at relative siblings; cp -RP keeps them relative.
  if [ -d "$INSTALL_DIR/node_modules" ] && [ -d "$INSTALL_DIR/$rel" ]; then
    ln -sfn "../$rel" "$INSTALL_DIR/node_modules/$pkg"
  fi
done

# Fail at install time, not on the operator's first launcher run: every entry
# the launchers will run must resolve the packages it imports.
if [ "${#ENTRIES[@]}" -gt 0 ]; then
  node "$REPO_DIR/scripts/check-installed-imports.mjs" \
    --root "$INSTALL_DIR" "${ENTRIES[@]}"
fi
