#!/bin/bash
# Atomically install one Rust binary into the Kervan bin directory (#676, #712).
#
# `cp` + `chmod +x` is not enough. Under the common `umask 002`, `cp` leaves the
# copy at 0664 and `chmod +x` only adds the execute bits, so the installed
# binary lands at 0775 — group-writable. `verifyCoreBinary`
# (ts-ipc/coreBinary.ts) refuses a group- or other-writable binary as a
# privilege-escalation vector, so an installer that only adds `+x` ships a tree
# its own CLI rejects, reported as the misleading
# "Core binary not found at 'kervan-core'" (#712). The mode is therefore set
# explicitly here, never inferred.
#
# Usage: install-binary.sh <src> <dest>
#
# All three shipped Rust binaries come from the same workspace output directory:
#   install-binary.sh kervan-core/target/release/kervan-core ~/.kervan/bin/kervan-core
#   install-binary.sh kervan-core/target/release/kervan-team ~/.kervan/bin/kervan-team
#   install-binary.sh kervan-core/target/release/kervan-web  ~/.kervan/bin/kervan-web
# .cargo/config.toml pins target-dir there after the workspace move (#1229).
# Since #1235 the Rust kervan-web binary replaces the retired Node/TS gateway
# server: install it here rather than copying or generating a tsx launcher.
#
#   <dest>.new    staging sibling, so a partial copy never appears at <dest>
#   <dest>.prev   the replaced binary, mode 0755, so `mv <dest>.prev <dest>` is
#                 a working manual rollback (only when <dest> exists)
set -euo pipefail

src="${1:-}"
dest="${2:-}"
if [ -z "$src" ] || [ -z "$dest" ]; then
  echo "usage: install-binary.sh <src> <dest>" >&2
  exit 2
fi
if [ ! -f "$src" ]; then
  echo "install-binary: source not found: $src" >&2
  exit 1
fi

if [ -e "$dest" ] && [ ! -f "$dest" ]; then
  echo "install-binary: refusing to overwrite non-regular file: $dest" >&2
  exit 1
fi

stage="${dest}.new"
dest_dir="$(dirname "$dest")"
if [ ! -d "$dest_dir" ]; then
  mkdir -p "$dest_dir"
  # Not the ambient umask: a group-writable bin directory lets a group member
  # replace the binary that the file mode is protecting.
  chmod 0755 "$dest_dir"
fi
cp "$src" "$stage"
# 0755 exactly: readable+executable for everyone, writable only by the owner.
# Do not "simplify" this to `chmod +x` — see the umask note above.
chmod 0755 "$stage"
if [ -f "$dest" ]; then
  cp -f "$dest" "${dest}.prev"
  chmod 0755 "${dest}.prev"
fi
mv -f "$stage" "$dest"
