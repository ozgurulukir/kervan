#!/usr/bin/env bash
# Sourced by install.sh (not executed): FORCE_DEPS/DRY_RUN/NO_PRUNE and
# PRUNE_COUNTS must land in the installer's own shell. Keeping the parsing here
# holds install.sh at its file-length cap (#778).
#
#   source "$SCRIPT_DIR/scripts/install-flags.sh" "$@"
#
# shellcheck disable=SC2034  # FORCE_DEPS/DRY_RUN/NO_PRUNE/PRUNE_COUNTS are read
# by the sourcing install.sh (install.sh:47), which shellcheck does not analyse
# in this run; the values must stay in the installer's own shell, so exporting
# them would be a behaviour change, not a lint fix (#822).

FORCE_DEPS=0
DRY_RUN=0
NO_PRUNE=0
for arg in "$@"; do
  case "$arg" in
    --force-deps|--reinstall-deps|-f) FORCE_DEPS=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --no-prune) NO_PRUNE=1 ;;
    *)
      echo "usage: install.sh [--force-deps|--reinstall-deps|-f] [--dry-run] [--no-prune]" >&2
      exit 1
      ;;
  esac
done

# The prune helpers are separate processes: pass the mode through the env.
if [ "$DRY_RUN" -eq 1 ]; then export KERVAN_INSTALL_DRY_RUN=1; fi
if [ "$NO_PRUNE" -eq 1 ]; then export KERVAN_INSTALL_NO_PRUNE=1; fi

# Machine-readable side channel for the final banner. Normalise a relative
# TMPDIR the same way install-workspace-pkg.sh does, or a helper invoked after
# a `cd` would write its counts to a different file than the others.
TMP_BASE="${TMPDIR:-/tmp}"
case "$TMP_BASE" in /*) ;; *) TMP_BASE=/tmp ;; esac
PRUNE_COUNTS="$(mktemp "$TMP_BASE/kervan-prune-counts.XXXXXXXXXX")"
export KERVAN_PRUNE_COUNTS_FILE="$PRUNE_COUNTS"
trap 'rm -f "$PRUNE_COUNTS"' EXIT
