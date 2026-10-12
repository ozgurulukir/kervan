#!/usr/bin/env bash
# BaoClaw Skills Catalog Synchronizer
# Idempotently injects or updates the Domain Skills & Capability Guide in BAOCLAW.md
# between <!-- BAOCLAW:SKILLS_REGISTRY_START --> and <!-- BAOCLAW:SKILLS_REGISTRY_END -->.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEFAULT_TARGET="${BAOCLAW_HOME:-$HOME/.baoclaw}/workspace/BAOCLAW.md"
TARGET_FILE="${1:-$DEFAULT_TARGET}"
DRY_RUN=0

if [ "${TARGET_FILE}" = "--dry-run" ]; then
  DRY_RUN=1
  TARGET_FILE="${2:-$DEFAULT_TARGET}"
fi

START_MARKER="<!-- BAOCLAW:SKILLS_REGISTRY_START -->"
END_MARKER="<!-- BAOCLAW:SKILLS_REGISTRY_END -->"

generate_catalog_block() {
  cat << 'EOF'
<!-- BAOCLAW:SKILLS_REGISTRY_START -->
## Domain Skills & Capability Guide

Use `Skill(skill: "<name>")` to load full instructions for specific workflows before execution:

### 1. Teams & Workflow Orchestration
- **`team-orchestration`**: Architect, validate, and execute multi-agent DAG teams, parallel analysis waves, and sequential pipelines using `TeamTool` and the `bao-team` CLI.
  - *When to use*: Coordinating 2 or more specialized sub-agents with dependencies or executing pre-configured templates (`software_audit`, `refactor_analysis`, `test_coverage`).
- **`team-worktrees`**: Ephemeral Git worktree isolation (`isolate_worktrees: true`) for parallel sub-agents with physical filesystem sandboxing and in-memory `git merge-tree` conflict pre-flight checks.
  - *When to use*: Parallel agents modifying code, refactoring submodules, or running concurrent builds/tests in the same repository.
- **`catalog-lineage`**: Event-sourced asset catalog (`CatalogTool`), deliverable freshness gates (`if_stale`), W3C PROV root-cause staleness diagnosis (`why`), and episodic incident tracking.
  - *When to use*: Verifying deliverable freshness, diagnosing why an artifact is stale, or inspecting historical sequence timelines.

### 2. Distributed Fleet Mesh & Hardware Affinity
- **`fleet-mesh`**: BaoClaw Distributed Fleet Mesh, sovereign Ed25519 identity, P2P encrypted transport, remote meta-tools, remote node affinity (`node_affinity`, `required_capabilities`), Operator Consent Gate, CAS deliverable transfer, and federated omni-search.
  - *When to use*: Routing tasks to remote hosts (GPU servers, build nodes) or querying peers across the local mesh.

### 3. Reasoning & Visual Media
- **`fable5-buff`**: Supercharged multi-pass deep reasoning protocol (exhaustive exploration, self-critique gate).
  - *When to use*: Complex architectural decisions, security vulnerability audits, performance optimization, or whenever maximum analytical rigor is needed.
- **`image-generation`**: Image generation and editing via CogView-4.
  - *When to use*: Generating illustrations, diagrams, or visual assets (prefers native `ImageGenTool` in running daemon).
<!-- BAOCLAW:SKILLS_REGISTRY_END -->
EOF
}

CATALOG_CONTENT="$(generate_catalog_block)"

if [ "$DRY_RUN" -eq 1 ]; then
  echo "--- DRY RUN: Generated Catalog Block ---"
  echo "$CATALOG_CONTENT"
  exit 0
fi

# Ensure parent directory exists
mkdir -p "$(dirname "$TARGET_FILE")"

if [ ! -f "$TARGET_FILE" ]; then
  # File does not exist: create with initial header and catalog block
  cat > "$TARGET_FILE" << EOF
# Project Notes & Instructions

$CATALOG_CONTENT
EOF
  echo "✓ Created $TARGET_FILE with Domain Skills Guide"
  exit 0
fi

# Target file exists: check if markers are already present
if grep -qF "$START_MARKER" "$TARGET_FILE" && grep -qF "$END_MARKER" "$TARGET_FILE"; then
  # Replace content between markers
  TMP_FILE="$(mktemp)"
  awk -v start="$START_MARKER" -v end="$END_MARKER" -v repl="$CATALOG_CONTENT" '
    BEGIN { inside = 0 }
    $0 ~ start {
      print repl
      inside = 1
      next
    }
    $0 ~ end {
      inside = 0
      next
    }
    !inside { print }
  ' "$TARGET_FILE" > "$TMP_FILE"
  mv "$TMP_FILE" "$TARGET_FILE"
  echo "✓ Updated existing Domain Skills Guide in $TARGET_FILE"
else
  # Markers not present: append catalog block to end of file
  TMP_FILE="$(mktemp)"
  cp "$TARGET_FILE" "$TMP_FILE"
  # Ensure trailing newline before appending
  if [ -s "$TMP_FILE" ] && [ "$(tail -c 1 "$TMP_FILE")" != "" ]; then
    echo "" >> "$TMP_FILE"
  fi
  echo "" >> "$TMP_FILE"
  echo "$CATALOG_CONTENT" >> "$TMP_FILE"
  mv "$TMP_FILE" "$TARGET_FILE"
  echo "✓ Appended Domain Skills Guide to $TARGET_FILE"
fi
