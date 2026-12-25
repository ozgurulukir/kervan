#!/bin/bash
# Kervan Installer — installs kervan command globally
# Fail on errors, unset variables and pipeline failures (#474): the installer
# performs recursive deletes against KERVAN_HOME, so a half-initialised
# variable must abort rather than expand to empty and re-target the delete.
set -euo pipefail

# Ensure execution with bash even if invoked with 'sh install.sh'
if [ -z "$BASH_VERSION" ]; then
  exec bash "$0" "$@"
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
INSTALL_DIR="${KERVAN_HOME:-$HOME/.kervan}"
BIN_DIR="${KERVAN_BIN_DIR:-$HOME/.local/bin}"

# The installer runs `rm -rf "$INSTALL_DIR/..."` in several places. Refuse a
# KERVAN_HOME override that would let those deletes destroy unrelated data:
# a non-absolute path, the filesystem root, or the home directory itself (#474).
if [ -z "$INSTALL_DIR" ] || [[ "$INSTALL_DIR" != /* ]] || [ "$INSTALL_DIR" = "/" ]; then
  echo "error: KERVAN_HOME must be a non-empty absolute path other than '/', got: '$INSTALL_DIR'" >&2
  exit 1
fi
if [ "$INSTALL_DIR" = "$HOME" ] || [ "$INSTALL_DIR" = "$HOME/" ]; then
  echo "error: refusing to install into KERVAN_HOME='$INSTALL_DIR' — the installer runs recursive deletes against it and would destroy your home directory." >&2
  echo "       Set KERVAN_HOME to a dedicated directory such as \$HOME/.kervan." >&2
  exit 1
fi

# shellcheck source=/dev/null
source "$SCRIPT_DIR/scripts/install-flags.sh" "$@"

echo "╔═══════════════════════════════════════╗"
echo "║            Kervan Installer           ║"
echo "╚═══════════════════════════════════════╝"
echo ""

# 1. Build Rust core and web gateway
echo "🔨 Building Rust core and web gateway (release)..."
(cd "$SCRIPT_DIR" && cargo build --release --locked --quiet -p kervan-core -p kervan-web) || {
  echo "error: cargo build --release --locked -p kervan-core -p kervan-web failed" >&2
  exit 1
}
echo "✓ Rust core and web gateway built"

# 2. Install workspace dependencies and build the CLI bundle.
# The repo is a single npm workspace root: one lockfile, one hoisted
# node_modules shared by all TS packages (ts-ipc + 4 gateways).
if [ ! -d "$SCRIPT_DIR/node_modules" ] || [ "$FORCE_DEPS" -eq 1 ]; then
  echo "📦 Installing workspace dependencies..."
  # npm ci is the only install path (#474): falling back to a plain
  # `npm install` silently abandons lockfile integrity, so fail loudly
  # with a remediation hint instead.
  if ! (cd "$SCRIPT_DIR" && npm ci --prefer-offline --no-audit --no-fund --silent); then
    echo "error: npm ci failed — refusing to fall back to an unlocked install." >&2
    echo "       Fix the failure above (stale lockfile? npm registry unreachable?) and re-run," >&2
    echo "       or run 'npm install' manually only if you accept the lockfile drift." >&2
    exit 1
  fi
fi
if [ -d "$SCRIPT_DIR/ts-ipc" ]; then
  echo "⚡ Building fast CLI bundle (esbuild)..."
  npm run build -w kervan-ipc --silent
  echo "✓ CLI bundle ready (ts-ipc/dist/kervan.mjs)"
fi
if [ -d "$SCRIPT_DIR/ui" ]; then
  echo "🎨 Building WebUI bundle (ui/dist)..."
  (cd "$SCRIPT_DIR" && npm run build:ui) || {
    echo "error: npm run build:ui failed" >&2
    exit 1
  }
  [ -f "$SCRIPT_DIR/ui/dist/index.html" ] || {
    echo "error: ui/dist/index.html missing after build; cannot install WebUI assets" >&2
    exit 1
  }
  echo "✓ WebUI bundle ready (ui/dist/)"
fi

# 3. Create install dirs (including isolated Home scratchpad workspace)
mkdir -p "$INSTALL_DIR/bin" "$INSTALL_DIR/workspace" "$BIN_DIR"
chmod 700 "$INSTALL_DIR/workspace" 2>/dev/null || true
# A 0775 bin dir lets a group member swap the 0755 binary installed into it.
chmod 0755 "$INSTALL_DIR/bin" 2>/dev/null || true
if [ ! -f "$INSTALL_DIR/workspace/.gitignore" ]; then
  printf "*\n!.gitignore\n" > "$INSTALL_DIR/workspace/.gitignore"
fi

# 4. Copy Rust binaries atomically via sibling staging + .prev backup (#676).
# The copy is chmod 0755 inside scripts/install-binary.sh: never a bare `cp` +
# `chmod +x`, which under `umask 002` lands 0775 and `verifyCoreBinary` then
# refuses — the installer must not ship a binary its own CLI rejects (#712).
BIN_INSTALLER="$SCRIPT_DIR/scripts/install-binary.sh"
bash "$BIN_INSTALLER" "$SCRIPT_DIR/kervan-core/target/release/kervan-core" "$INSTALL_DIR/bin/kervan-core"
echo "✓ Rust binary kervan-core → $INSTALL_DIR/bin/"

if [ ! -f "$SCRIPT_DIR/kervan-core/target/release/kervan-team" ]; then
  echo "⚠️  kervan-team binary not found in target/release/ — building kervan-team..."
  (cd "$SCRIPT_DIR/kervan-core" && cargo build --release --locked --bin kervan-team --quiet)
fi
if [ -f "$SCRIPT_DIR/kervan-core/target/release/kervan-team" ]; then
  bash "$BIN_INSTALLER" "$SCRIPT_DIR/kervan-core/target/release/kervan-team" "$INSTALL_DIR/bin/kervan-team"
  rm -f "$BIN_DIR/kervan-team"
  ln -sf "$INSTALL_DIR/bin/kervan-team" "$BIN_DIR/kervan-team"
  echo "✓ Rust binary kervan-team → $INSTALL_DIR/bin/ & $BIN_DIR/kervan-team"
fi
WEB_BIN="$SCRIPT_DIR/kervan-core/target/release/kervan-web"
[ -x "$WEB_BIN" ] || { echo "error: kervan-web binary missing; run: cargo build --release --locked -p kervan-web" >&2; exit 1; }
bash "$BIN_INSTALLER" "$WEB_BIN" "$INSTALL_DIR/bin/kervan-web"
# #1298: the launcher-default rung was dead on installs (bare binary, no env),
# so a fresh install fell through to the launch cwd — which can sit inside
# the state root. A tiny wrapper pins the rung to the operator home without
# overriding an explicit operator setting. `exec` keeps PID/signal semantics
# (`current_exe` still resolves to the real binary for the #1297 watch).
# A pre-#1298 install left this path as a symlink to the real binary;
# `>` would follow it and overwrite the binary with the wrapper text,
# bricking every later invocation in an exec loop (PR #1310 review B1).
rm -f "$BIN_DIR/kervan-web"
cat > "$BIN_DIR/kervan-web" << EOF
#!/bin/sh
export KERVAN_WEB_DEFAULT_ROOTS="\${KERVAN_WEB_DEFAULT_ROOTS:-\$HOME}"
exec "$INSTALL_DIR/bin/kervan-web" "\$@"
EOF
chmod 0755 "$BIN_DIR/kervan-web"
echo "✓ Rust binary kervan-web → $INSTALL_DIR/bin/ & $BIN_DIR/kervan-web (wrapper)"

if [ -d "$SCRIPT_DIR/ui/dist" ]; then
  UI_DEST="$INSTALL_DIR/web/ui"
  UI_STAGE="$INSTALL_DIR/web/.ui.stage.$$"
  UI_PREV="$INSTALL_DIR/web/.ui.prev"
  mkdir -p "$INSTALL_DIR/web"
  rm -rf "$UI_STAGE" "$UI_PREV"
  cp -R "$SCRIPT_DIR/ui/dist" "$UI_STAGE"
  chmod -R go-w "$UI_STAGE" 2>/dev/null || true
  [ -f "$UI_STAGE/index.html" ] || {
    rm -rf "$UI_STAGE"
    echo "error: staged ui/dist is missing index.html" >&2
    exit 1
  }
  if [ -d "$UI_DEST" ]; then
    mv "$UI_DEST" "$UI_PREV"
  fi
  if ! mv "$UI_STAGE" "$UI_DEST"; then
    [ -d "$UI_PREV" ] && mv "$UI_PREV" "$UI_DEST"
    rm -rf "$UI_STAGE"
    echo "error: failed to move staged WebUI bundle into $UI_DEST" >&2
    exit 1
  fi
  rm -rf "$UI_PREV"
  echo "✓ WebUI bundle → $UI_DEST"
fi

# 5. Copy workspace packages (ts-ipc and gateways). The copy rules and the
# prune that keeps the destination from accumulating files the repo no longer
# ships live together in scripts/install-workspace-pkg.sh (#773): a stale module
# left in place can satisfy an import the repo has already deleted.
copy_workspace_pkg() {
  bash "$SCRIPT_DIR/scripts/install-workspace-pkg.sh" \
    "$SCRIPT_DIR" "$INSTALL_DIR" "$1"
}

# Clean up legacy flat kervan-* directories or symlinks from earlier installs
rm -rf "$INSTALL_DIR/kervan-telegram" "$INSTALL_DIR/kervan-web" "$INSTALL_DIR/kervan-feishu" "$INSTALL_DIR/kervan-whatsapp"
if [ -d "$INSTALL_DIR/gateways" ]; then
  find "$INSTALL_DIR/gateways" -maxdepth 1 -type l -exec rm -f {} +
fi

copy_workspace_pkg "ts-ipc"
copy_workspace_pkg "gateways/telegram"
copy_workspace_pkg "gateways/web"
copy_workspace_pkg "gateways/feishu"
copy_workspace_pkg "gateways/whatsapp"

# A gateway directory the repo no longer ships is not touched by the five
# copies above; scripts/install-prune.mjs removes only installer-created ones
# (package name starts with `kervan-`), never an operator's stray (#778).
node "$SCRIPT_DIR/scripts/install-prune.mjs" retired "$INSTALL_DIR"

# 6. Turn the destination into a mini workspace root and install its
# dependencies. Delegated to scripts/install-ts-deps.sh, which mirrors both the
# hoisted tree and the per-workspace trees npm refuses to hoist, then fails
# loudly if a launcher entry cannot resolve a package it imports (#743).
# "<entry subpath>|<launcher name>|<help text>" — one list drives both the
# dependency check here and the launchers generated in step 8.
LAUNCHERS=(
  "gateways/telegram/src/gateway.ts|kervan-telegram|Telegram bot gateway"
  "gateways/feishu/src/gateway.ts|kervan-feishu|Feishu bot gateway"
  "gateways/whatsapp/src/gateway.ts|kervan-whatsapp|WhatsApp gateway"
)
DEPS_ENTRIES=("ts-ipc/cli.ts")
for spec in "${LAUNCHERS[@]}"; do
  DEPS_ENTRIES+=("${spec%%|*}")
done
bash "$SCRIPT_DIR/scripts/install-ts-deps.sh" \
  "$SCRIPT_DIR" "$INSTALL_DIR" "$FORCE_DEPS" "${DEPS_ENTRIES[@]}"

# Lifecycle scripts did not run during the copy — probe the destination's
# native AES and apply the Baileys/libsignal patches there if needed.
if [ -d "$INSTALL_DIR/gateways/whatsapp" ]; then
  (cd "$INSTALL_DIR" && node gateways/whatsapp/scripts/apply-crypto-patch.cjs) \
    || echo "⚠️  crypto patch probe failed in $INSTALL_DIR — WhatsApp gateway may hit broken AES"
fi

# 7. Built-in Skills & Templates
# Delegates to the Rust bundled-skill installer (#372) instead of a blind
# `cp -r`: it tracks what it installed in <skills>/.kervan-bundled.json, marks
# those entries as `builtin` provenance in `kervan skills status`, and
# preserves (skips + backs up) any skill you edited. `--force-bundled`
# overwrites regardless.
CORE_BIN="$SCRIPT_DIR/kervan-core/target/release/kervan-core"
if [ -d "$SCRIPT_DIR/.kervan/skills" ]; then
  # KERVAN_HOME is pinned to INSTALL_DIR so the CLI and the rest of this script
  # always agree on the skills root, even when KERVAN_HOME was exported.
  if KERVAN_HOME="$INSTALL_DIR" "$CORE_BIN" skills install --bundled \
       --source "$SCRIPT_DIR/.kervan/skills"; then
    echo "✓ Built-in skills → $INSTALL_DIR/skills/ (marker: .kervan-bundled.json)"
  else
    echo ""
    echo "⚠️  ────────────────────────────────────────────────────────────────"
    echo "⚠️  Bundled-skill installer FAILED — falling back to a plain copy."
    echo "⚠️  In this fallback path:"
    echo "⚠️    • there is NO .kervan-bundled.json marker"
    echo "⚠️    • skill-edit protection is NOT active (an empty root gets overwritten)"
    echo "⚠️    • provenance is NOT active (every entry reports source: user)"
    echo "⚠️  Re-run this installer (or '$CORE_BIN skills install --bundled"
    echo "⚠️    --source <repo>/.kervan/skills') once the failure above is fixed."
    echo "⚠️  ────────────────────────────────────────────────────────────────"
    mkdir -p "$INSTALL_DIR/skills"
    # Never a blind `cp -r` over a populated skills root (#377): that is the
    # data-loss path #372 removed, and Windows already warns-and-skips here.
    # Seed only an empty/absent root; otherwise leave the operator's tree alone.
    if [ -z "$(ls -A "$INSTALL_DIR/skills" 2>/dev/null)" ]; then
      cp -R "$SCRIPT_DIR/.kervan/skills/." "$INSTALL_DIR/skills/"
      echo "⚠️  Built-in skills → $INSTALL_DIR/skills/ (UNPROTECTED plain copy: the target was empty)"
    else
      echo "⚠️  $INSTALL_DIR/skills/ is NOT empty — skipping the copy, your existing skills"
      echo "⚠️    were left untouched (no overwrite). Fix the failure above and re-run to"
      echo "⚠️    get the installer-managed set + marker."
    fi
  fi
fi
if [ -d "$SCRIPT_DIR/kervan-core/tests/fixtures" ]; then
  mkdir -p "$INSTALL_DIR/fixtures"
  cp -R "$SCRIPT_DIR/kervan-core/tests/fixtures/." "$INSTALL_DIR/fixtures/"
  echo "✓ DAG templates & fixtures → $INSTALL_DIR/fixtures/"
fi

# 8. Launcher functions
make_launcher() {
  local name="$1" target_subpath="$2" help="$3"
  cat > "$BIN_DIR/$name" << EOF
#!/bin/bash
# Kervan $name — $help
export KERVAN_HOME="\${KERVAN_HOME:-$INSTALL_DIR}"
export KERVAN_CORE_BIN="\$KERVAN_HOME/bin/kervan-core"
export KERVAN_TEAM_BIN="\$KERVAN_HOME/bin/kervan-team"
export PATH="\$KERVAN_HOME/bin:\$PATH"
exec "\$KERVAN_HOME/node_modules/.bin/tsx" "\$KERVAN_HOME/$target_subpath" "\$@"
EOF
  chmod 0755 "$BIN_DIR/$name"
  echo "✓ $name → $BIN_DIR/$name"
}

# CLI launcher (fast prebundled .mjs first, tsx fallback)
# Unquoted heredoc bakes the resolved INSTALL_DIR in as the default; every
# runtime `$` is escaped so it survives into the generated launcher (#575).
cat > "$BIN_DIR/kervan" << LAUNCHER
#!/bin/bash
export KERVAN_HOME="\${KERVAN_HOME:-$INSTALL_DIR}"
export KERVAN_CORE_BIN="\$KERVAN_HOME/bin/kervan-core"
export KERVAN_TEAM_BIN="\$KERVAN_HOME/bin/kervan-team"
export PATH="\$KERVAN_HOME/bin:\$PATH"

if [ -f "\$KERVAN_HOME/ts-ipc/dist/kervan.mjs" ]; then
  exec node "\$KERVAN_HOME/ts-ipc/dist/kervan.mjs" "\$@"
else
  exec "\$KERVAN_HOME/node_modules/.bin/tsx" "\$KERVAN_HOME/ts-ipc/cli.ts" "\$@"
fi
LAUNCHER
chmod 0755 "$BIN_DIR/kervan"
echo "✓ kervan → $BIN_DIR/kervan"

# Other gateway launchers
for spec in "${LAUNCHERS[@]}"; do
  IFS='|' read -r entry name help <<< "$spec"
  make_launcher "$name" "$entry" "$help"
done

# 9. Docs
mkdir -p "$INSTALL_DIR/docs"
if [ -d "$SCRIPT_DIR/docs" ]; then
  cp "$SCRIPT_DIR/docs/"*.md "$INSTALL_DIR/docs/" 2>/dev/null || true
  echo "✓ docs/*.md → $INSTALL_DIR/docs/"
fi

# 10. Systemd service cleanup: MCP servers are now managed by the daemon
# itself; remove any leftover launcher hook and stale binary so the unit
# never references a file that no longer exists.
SYSTEMD_DIR="$HOME/.config/systemd/user"
if [ -d "$SYSTEMD_DIR" ] && [ -f "$SYSTEMD_DIR/kervan.service" ]; then
  # Never rewrite a unit that launches a binary from another prefix (#575):
  # only the install directory's own unit is ours to touch.
  exec_starts="$(grep -E "^ExecStart=" "$SYSTEMD_DIR/kervan.service" 2>/dev/null || true)"
  if [[ "$exec_starts" == *"$INSTALL_DIR"* ]] \
    && grep -q "ExecStartPre.*mcp-servers" "$SYSTEMD_DIR/kervan.service" 2>/dev/null; then
    sed -i "/ExecStartPre=.*mcp-servers/d" "$SYSTEMD_DIR/kervan.service"
    echo "✓ Removed obsolete mcp-servers hook from kervan.service"
    echo "  Run: systemctl --user daemon-reload"
  fi
fi
if [ -f "$INSTALL_DIR/bin/mcp-servers" ]; then
  rm -f "$INSTALL_DIR/bin/mcp-servers"
  echo "✓ Removed obsolete $INSTALL_DIR/bin/mcp-servers (daemon manages MCP servers now)"
fi

# Since #1235 the web gateway is the Rust binary installed through
# install-binary.sh, not a tsx launcher. A running binary keeps the code it
# loaded at spawn, so it must be restarted to pick up an update.
if command -v pgrep >/dev/null 2>&1 && pgrep -f "bin/kervan-web" >/dev/null 2>&1; then
  echo "⚠️  Detected a running kervan-web gateway — restart it to pick up this update."
else
  echo "ℹ️  If a kervan-web gateway was running during this update, restart it to pick up this update."
fi

echo ""
echo "═══════════════════════════════════════"
echo "  Installation complete!"
node "$SCRIPT_DIR/scripts/install-prune.mjs" banner
echo ""
echo "  Quick start:"
echo "    kervan              # terminal chat & fleet manager (/project, /team)"
echo "    kervan-team             # multi-agent team workbench & live cockpit"
echo "    kervan-web          # browser chat (http://localhost:8080)"
echo ""
echo "  Shell completion (subcommands only; this does not touch your rc files):"
echo "    bash:  eval \"\$(kervan completion bash)\"      # or > /etc/bash_completion.d/kervan"
echo "    zsh:   eval \"\$(kervan completion zsh)\"      # or > \"\${fpath[1]}/_kervan\""
echo "    fish:  kervan completion fish | source       # or > ~/.config/fish/completions/kervan.fish"
echo ""
echo "  Config: ~/.kervan/config.json"
echo "    { \"model_profiles\": { \"glm52\": { \"model\": \"glm-5.2\","
echo "        \"api_type\": \"anthropic\", \"api_key\": \"...\","
echo "        \"base_url\": \"...\", \"context_window\": 1000000 } },"
echo "      \"primary_profile\": \"glm52\","
# REVIEW CHECKPOINT (trust Faz 3): fresh installs get the workspace trust
# gate ENABLED via this template — the code default stays shadow
# (enabled=false) so existing installs and regression tests are untouched;
# flipping the code default itself is a separate follow-up decision.
# Onboarding UX: the first interactive run in the daemon's own workspace
# shows the trust card, the operator grants, done. Headless starts instead
# fail closed with `kervan trust add` remediation until the workspace is
# trusted — see SECURITY.md "Workspace Trust Model" and
# docs/operations/trust-gate-and-dependabot.md "Enabling the Trust Gate".
echo "      \"trust_gate\": { \"enabled\": true } }"
echo ""
echo "  Workspace trust: the gate starts ENABLED once the config template above is adopted."
echo "    First interactive run shows a trust card for the workspace —"
echo "    grant full/read-only (persisted to ~/.kervan/config.json)."
echo "    Headless runs in untrusted workspaces refuse with"
echo "    'kervan trust add <path>'; set trust_gate.enabled=false to go"
echo "    shadow (audit-only) instead."
echo ""
echo "  Optional: register daemon as system service"
echo "    Linux:   cp deploy/systemd/kervan.service ~/.config/systemd/user/"
echo "             systemctl --user enable --now kervan"
echo "    macOS:   cp deploy/launchd/com.kervan.daemon.plist ~/Library/LaunchAgents/"
echo "             launchctl load ~/Library/LaunchAgents/com.kervan.daemon.plist"
echo "    Windows: PowerShell -File deploy/windows/install.ps1"
echo ""
echo "  Docs: ~/.kervan/docs/usage/README.md | ~/.kervan/docs/teams/README.md"
echo "═══════════════════════════════════════"
