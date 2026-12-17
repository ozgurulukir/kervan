#!/usr/bin/env bash
# Guard against dangling npm-workspace links under node_modules.
#
# The `ts-ipc` package is published as `kervan-ipc`, so npm workspaces create
# node_modules/kervan-ipc -> ../ts-ipc. A stale link (for example one left
# pointing at a scratch path from an old worktree install) breaks the root
# `npm run typecheck`, the husky/lint-staged pre-commit hook, and parts of the
# gateways/web suite with `Cannot find module 'kervan-ipc'` — which tempts
# `git commit --no-verify`. This script detects that condition and repairs the
# known workspace links.
#
# Portability (#1203): BSD/macOS find has no `-xtype`, `-printf` or `-maxdepth`.
# `find` only lists symlinks; the shell applies the same `[ -L ] && [ ! -e ]`
# predicate as `repair()` and prints the target itself. A find failure is
# reported with its stderr instead of being swallowed into an empty result.
#
# Usage:
#   scripts/check-workspace-links.sh          # report only (exit 1 if broken)
#   scripts/check-workspace-links.sh --fix    # report + repair known links
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root" || exit 1

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
links="$tmp_dir/links"
find_errors="$tmp_dir/find-errors"

scan() {
  if ! find . -path '*/node_modules/*' -type l -print >"$links" 2>"$find_errors"; then
    echo "error: symlink scan failed:" >&2
    sed 's/^/  /' "$find_errors" >&2
    return 1
  fi
  while IFS= read -r link; do
    if [ -L "$link" ] && [ ! -e "$link" ]; then
      target="$(readlink "$link" 2>/dev/null || echo '(unreadable)')"
      printf '  %s -> %s\n' "$link" "$target"
    fi
  done <"$links" | sort
}

broken="$(scan)"

if [ -z "$broken" ]; then
  echo "OK: no dangling symlinks under node_modules"
  exit 0
fi

echo "Dangling symlinks under node_modules:"
printf '%s\n' "$broken"

if [ "${1:-}" != "--fix" ]; then
  echo
  echo "Repair the known workspace links with: scripts/check-workspace-links.sh --fix"
  exit 1
fi

repair() {
  local link="$1" target="$2"
  if [ -L "$link" ] && [ ! -e "$link" ]; then
    rm -f "$link" && ln -s "$target" "$link" && echo "repaired: $link -> $target"
  fi
}

# Workspace package name -> relative source directory (see ts-ipc/package.json).
repair node_modules/kervan-ipc ../ts-ipc

remaining="$(scan)"
if [ -z "$remaining" ]; then
  echo "OK: all dangling workspace links repaired"
  exit 0
fi

echo
echo "Still dangling (repair manually — check package.json workspaces):"
printf '%s\n' "$remaining"
exit 1
