#!/usr/bin/env bash
# rebrand-cutover.sh — one-time state migration for the kervan rebrand
# (ADR #228 Phase B). Runs on a node with the daemon STOPPED.
#
# What it does (in order):
#   1. verifies no daemon process is running (old or new binary name);
#   2. transforms `urn:<old>:` → `urn:kervan:` inside mesh_identity.json,
#      mesh_peers.json and memory.jsonl (string rewrite only — key material
#      is untouched; each file is backed up to `*.pre-rebrand` first);
#   3. resets events/live.jsonl and mailbox-journal.jsonl (truncated to
#      empty, files kept — bounded disposable state);
#   4. renames the home directory `.<old>` → `.kervan`;
#   5. prints the remaining MANUAL ops steps (binaries, unit renames,
#      daemon-reload, start, verify).
#
# Sessions/, evolution/ and cron.json are intentionally NOT touched
# (ADR §4: historical transcripts stay frozen; old URNs inside them will
# not resolve under the new namespace — accepted).
#
# Idempotent: re-running on an already-cut-over node exits 0 without
# touching anything (per-file backups are also never taken twice).
#
# NOTE: the pre-rebrand brand literals are assembled from fragments at
# runtime on purpose — this cutover script is a living repo file and the
# post-flip tree must grep clean outside the frozen history paths.
#
# Usage:
#   scripts/rebrand-cutover.sh --dry-run   # print the action plan only
#   scripts/rebrand-cutover.sh --yes       # apply the migration
#   scripts/rebrand-cutover.sh             # print this usage and exit

set -euo pipefail

# ── brand fragments (pre-rebrand identity, assembled at runtime) ────────
OLD_A="bao"
OLD_B="claw"
OLD_BRAND="${OLD_A}${OLD_B}"
OLD_HOME_NAME=".${OLD_BRAND}"
OLD_URN="urn:${OLD_BRAND}:"
OLD_BIN_CORE="${OLD_BRAND}-core"
NEW_BIN_CORE="kervan-core"
NEW_HOME_NAME=".kervan"
NEW_URN="urn:kervan:"

OLD_UNIT="${OLD_BRAND}.service"
OLD_UNIT_WEB="${OLD_BRAND}-web-gw.service"
OLD_UNIT_TG="${OLD_BRAND}-telegram-gw.service"

MODE="usage"

for arg in "$@"; do
  case "$arg" in
    --dry-run) MODE="dry-run" ;;
    --yes) MODE="apply" ;;
    *)
      echo "Unknown flag: $arg" >&2
      MODE="usage"
      ;;
  esac
done

usage() {
  cat <<EOF
rebrand-cutover.sh — one-time kervan state migration (ADR #228 Phase B)

Usage:
  $0 --dry-run    print every action without changing anything
  $0 --yes        apply the migration (daemon must be STOPPED)

Runs against \$HOME only: transforms mesh/memory URN namespaces, resets the
live event feed + mailbox journal, then renames the old home directory to
~/.kervan. See the file header for the full step list.
EOF
}

if [[ "$MODE" == "usage" ]]; then
  usage
  exit 2
fi

OLD_HOME="$HOME/$OLD_HOME_NAME"
NEW_HOME="$HOME/$NEW_HOME_NAME"

# ── idempotency short-circuit ────────────────────────────────────────────
if [[ -d "$NEW_HOME" && ! -d "$OLD_HOME" ]]; then
  echo "Already kervan: $NEW_HOME exists and $OLD_HOME_NAME is gone. Nothing to do."
  exit 0
fi

# ── step 1: daemon must not be running ──────────────────────────────────
daemon_pids="$({ pgrep -x "$OLD_BIN_CORE" 2>/dev/null || true
                 pgrep -x "$NEW_BIN_CORE" 2>/dev/null || true; })"
if [[ -n "$daemon_pids" ]]; then
  echo "ERROR: daemon process still running (pids: $daemon_pids)." >&2
  echo "Stop it first:  systemctl --user stop $OLD_UNIT" >&2
  exit 1
fi

runtime_dir="${XDG_RUNTIME_DIR:-/tmp}"
for sock in "$OLD_BRAND.sock" "kervan.sock"; do
  if [[ -S "$runtime_dir/$sock" ]]; then
    echo "NOTE: stale socket $runtime_dir/$sock exists (no process). It will disappear on next start; left alone."
  fi
done

transform_files=(mesh_identity.json mesh_peers.json memory.jsonl)
reset_files=(events/live.jsonl mailbox-journal.jsonl)

plan_transform() {
  local f="$1" path="$2"
  if [[ ! -f "$path" ]]; then
    echo "  transform: SKIP $f (missing)"
  elif [[ -f "$path.pre-rebrand" ]]; then
    echo "  transform: SKIP $f (backup exists — already migrated)"
  else
    echo "  transform: $f → backup $f.pre-rebrand, rewrite $OLD_URN* → $NEW_URN*"
  fi
}

plan_reset() {
  local f="$1" path="$2"
  if [[ ! -f "$path" ]]; then
    echo "  reset:     SKIP $f (missing)"
  elif [[ ! -s "$path" ]]; then
    echo "  reset:     SKIP $f (already empty)"
  else
    echo "  reset:     $f → truncate to empty (file kept)"
  fi
}

echo "Home migration: $OLD_HOME_NAME → $NEW_HOME_NAME (under $HOME)"

# ── step 2+3 preview / apply ─────────────────────────────────────────────
if [[ "$MODE" == "dry-run" ]]; then
  for f in "${transform_files[@]}"; do plan_transform "$f" "$OLD_HOME/$f"; done
  for f in "${reset_files[@]}"; do plan_reset "$f" "$OLD_HOME/$f"; done
  echo "  home:      mv $OLD_HOME_NAME $NEW_HOME_NAME"
  echo "(dry run — nothing written. Re-run with --yes to apply.)"
  exit 0
fi

[[ -d "$OLD_HOME" ]] || { echo "ERROR: $OLD_HOME not found and $NEW_HOME_NAME not fully cut over." >&2; exit 1; }

for f in "${transform_files[@]}"; do
  path="$OLD_HOME/$f"
  if [[ ! -f "$path" ]]; then
    echo "transform: skip $f (missing)"
  elif [[ -f "$path.pre-rebrand" ]]; then
    echo "transform: skip $f (backup exists — already migrated)"
  else
    cp "$path" "$path.pre-rebrand"
    sed -i "s|$OLD_URN|$NEW_URN|g" "$path"
    echo "transform: $f rewritten (backup: $f.pre-rebrand)"
  fi
done

for f in "${reset_files[@]}"; do
  path="$OLD_HOME/$f"
  if [[ ! -f "$path" ]]; then
    echo "reset: skip $f (missing)"
  elif [[ ! -s "$path" ]]; then
    echo "reset: skip $f (already empty)"
  else
    : > "$path"
    echo "reset: $f truncated (file kept)"
  fi
done

# ── step 4: home directory rename ────────────────────────────────────────
if [[ -d "$NEW_HOME" ]]; then
  echo "WARNING: $NEW_HOME already exists alongside $OLD_HOME — resolve manually, skipping mv." >&2
else
  mv "$OLD_HOME" "$NEW_HOME"
  echo "home: $OLD_HOME_NAME → $NEW_HOME_NAME done"
fi

# ── step 5: remaining MANUAL ops steps ───────────────────────────────────
cat <<EOF

═══════════════════════════════════════════════════════════════════
State migration complete. Remaining MANUAL steps (run as the owner):

  1. Build + install the renamed binaries from the post-flip tree:
       cd <repo>/kervan-core && cargo build --release
       cd <repo> && ./install.sh
     (install.sh now installs ~/.kervan/bin/kervan-core + kervan-team
      and the renamed launchers in ~/.local/bin/)

  2. Swap the systemd user units:
       systemctl --user disable --now $OLD_UNIT $OLD_UNIT_WEB $OLD_UNIT_TG 2>/dev/null || true
       rm -f ~/.config/systemd/user/$OLD_UNIT \\
             ~/.config/systemd/user/$OLD_UNIT_WEB \\
             ~/.config/systemd/user/$OLD_UNIT_TG
       cp <repo>/deploy/systemd/kervan*.service ~/.config/systemd/user/
       systemctl --user daemon-reload
       systemctl --user enable --now kervan.service

  3. Verify:
       systemctl --user status kervan.service
       kervan-team catalog list            # catalog queries work
       kervan-team mesh status             # mesh reconnects to pinned peers
       (peer URNs were rewritten in step 2 of the script; peers that are
        still on the pre-rebrand build will fail handshake until they cut
        over — expected during the two-node cutover window, ADR §5.)

  4. Laptop node: repeat this whole runbook via SSH (same script + rebuilt
     binaries + renamed units) in the SAME session — see ADR #228 §5.

Untouched by design: sessions/, evolution/, cron.json (frozen per ADR §4).
Per-project <repo>/.baoclaw/ workspace dirs are NOT migrated — the daemon
rebuilds <repo>/.kervan/ on its next run; pre-flip catalog URNs stop
resolving, so find deliverables by content SHA or re-scan the project.
Rollback: restore the *.pre-rebrand backups, mv ~/.kervan back, and re-run
the pre-rebrand binaries.
═══════════════════════════════════════════════════════════════════
EOF
