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
if [ -z "$INSTALL_DIR" ] || [ ! "$INSTALL_DIR" = "${INSTALL_DIR#/}" ] || [ "$INSTALL_DIR" = "/" ]; then
  echo "error: KERVAN_HOME must be a non-empty absolute path other than '/', got: '$INSTALL_DIR'" >&2
  exit 1
fi
if [ "$INSTALL_DIR" = "$HOME" ] || [ "$INSTALL_DIR" = "$HOME/" ]; then
  echo "error: refusing to install into KERVAN_HOME='$INSTALL_DIR' — the installer runs recursive deletes against it and would destroy your home directory." >&2
  echo "       Set KERVAN_HOME to a dedicated directory such as \$HOME/.kervan." >&2
  exit 1
fi

FORCE_DEPS=0
for arg in "$@"; do
  case "$arg" in
    --force-deps|--reinstall-deps|-f)
      FORCE_DEPS=1
      ;;
  esac
done

echo "╔═══════════════════════════════════════╗"
echo "║            Kervan Installer           ║"
echo "╚═══════════════════════════════════════╝"
echo ""

# 1. Build Rust core
echo "🔨 Building Rust core (release)..."
cd "$SCRIPT_DIR/kervan-core"
cargo build --release --quiet
cd "$SCRIPT_DIR"
echo "✓ Rust core built"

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

# 3. Create install dirs (including isolated Home scratchpad workspace)
mkdir -p "$INSTALL_DIR/bin" "$INSTALL_DIR/workspace" "$BIN_DIR"
chmod 700 "$INSTALL_DIR/workspace" 2>/dev/null || true
if [ ! -f "$INSTALL_DIR/workspace/.gitignore" ]; then
  printf "*\n!.gitignore\n" > "$INSTALL_DIR/workspace/.gitignore"
fi

# 4. Copy Rust binaries (unlink first to avoid ETXTBUSY if daemon is running)
rm -f "$INSTALL_DIR/bin/kervan-core"
cp "$SCRIPT_DIR/kervan-core/target/release/kervan-core" "$INSTALL_DIR/bin/kervan-core"
chmod +x "$INSTALL_DIR/bin/kervan-core"
echo "✓ Rust binary kervan-core → $INSTALL_DIR/bin/"

if [ -f "$SCRIPT_DIR/kervan-core/target/release/kervan-team" ]; then
  rm -f "$INSTALL_DIR/bin/kervan-team"
  cp "$SCRIPT_DIR/kervan-core/target/release/kervan-team" "$INSTALL_DIR/bin/kervan-team"
  chmod +x "$INSTALL_DIR/bin/kervan-team"
  rm -f "$BIN_DIR/kervan-team"
  ln -sf "$INSTALL_DIR/bin/kervan-team" "$BIN_DIR/kervan-team"
  echo "✓ Rust binary kervan-team → $INSTALL_DIR/bin/ & $BIN_DIR/kervan-team"
else
  echo "⚠️  kervan-team binary not found in target/release/ — building kervan-team..."
  (cd "$SCRIPT_DIR/kervan-core" && cargo build --release --bin kervan-team --quiet)
  if [ -f "$SCRIPT_DIR/kervan-core/target/release/kervan-team" ]; then
    rm -f "$INSTALL_DIR/bin/kervan-team"
    cp "$SCRIPT_DIR/kervan-core/target/release/kervan-team" "$INSTALL_DIR/bin/kervan-team"
    chmod +x "$INSTALL_DIR/bin/kervan-team"
    rm -f "$BIN_DIR/kervan-team"
    ln -sf "$INSTALL_DIR/bin/kervan-team" "$BIN_DIR/kervan-team"
    echo "✓ Rust binary kervan-team → $INSTALL_DIR/bin/ & $BIN_DIR/kervan-team"
  fi
fi

# 5. Copy workspace packages (ts-ipc and gateways)
copy_workspace_pkg() {
  local rel="$1"
  local src="$SCRIPT_DIR/$rel"
  local dst="$INSTALL_DIR/$rel"
  [ ! -d "$src" ] && return 0
  [ -L "$dst" ] && rm -f "$dst"
  mkdir -p "$dst"

  # Copy all TS/TSX sources while preserving subdirectories (cli, gateway,
  # protocol, tui, src, etc.), excluding test files and build artifacts.
  (
    cd "$src"
    find . -type f \( -name "*.ts" -o -name "*.tsx" -o -name "*.d.ts" \) \
      ! -name "*.test.ts" ! -name "*.test.tsx" \
      ! -path "*/node_modules/*" ! -path "*/dist/*" | while IFS= read -r f; do
        mkdir -p "$dst/$(dirname "$f")"
        cp "$f" "$dst/$f"
      done
  )
  # public static assets (web)
  if [ -d "$src/public" ]; then
    mkdir -p "$dst/public" && cp -r "$src/public/." "$dst/public/"
  fi
  # Gateway-specific install hooks and patch-package patches
  if [ -d "$src/scripts" ]; then
    mkdir -p "$dst/scripts" && cp -r "$src/scripts/." "$dst/scripts/"
  fi
  if [ -d "$src/patches" ]; then
    mkdir -p "$dst/patches" && cp -r "$src/patches/." "$dst/patches/"
  fi
  # dist bundle directory — cleared before copy so stale artifacts from
  # older builds (e.g. pre-rebrand outfiles) never persist on destination.
  if [ -d "$src/dist" ]; then
    rm -rf "$dst/dist"
    mkdir -p "$dst/dist" && cp -r "$src/dist/." "$dst/dist/"
  fi
  # package metadata
  cp "$src/package.json" "$dst/" 2>/dev/null || true
  cp "$src/tsconfig.json" "$dst/" 2>/dev/null || true

  # Dependencies are NOT installed per package: the destination is a mini
  # workspace root and shares one hoisted node_modules (installed below).
  rm -rf "$dst/node_modules"

  echo "✓ $rel → $dst"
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

# 6. Turn the destination into a mini workspace root and install its
# dependencies. cp -RP preserves relative workspace symlinks inside
# node_modules (node_modules/kervan-web -> ../gateways/web, etc.), which
# resolve directly against the matching layout in INSTALL_DIR.
DEST_DEPS_STALE=0
if [ ! -d "$INSTALL_DIR/node_modules" ]; then
  DEST_DEPS_STALE=1
elif ! cmp -s "$SCRIPT_DIR/package-lock.json" "$INSTALL_DIR/package-lock.json"; then
  DEST_DEPS_STALE=1
fi
[ "$FORCE_DEPS" -eq 1 ] && DEST_DEPS_STALE=1
cp "$SCRIPT_DIR/package.json" "$INSTALL_DIR/package.json"
cp "$SCRIPT_DIR/package-lock.json" "$INSTALL_DIR/package-lock.json"
[ -f "$SCRIPT_DIR/tsconfig.base.json" ] && cp "$SCRIPT_DIR/tsconfig.base.json" "$INSTALL_DIR/tsconfig.base.json"
if [ "$DEST_DEPS_STALE" -eq 1 ]; then
  echo "📦 Installing destination workspace dependencies..."
  rm -rf "$INSTALL_DIR/node_modules"
  cp -RP "$SCRIPT_DIR/node_modules" "$INSTALL_DIR/node_modules" 2>/dev/null \
    || (cd "$INSTALL_DIR" && npm ci --include=dev --prefer-offline --no-audit --no-fund --silent)
fi

# Ensure node_modules workspace symlinks point to relative sibling paths
if [ -d "$INSTALL_DIR/node_modules" ]; then
  ln -sfn "../ts-ipc" "$INSTALL_DIR/node_modules/kervan-ipc"
  ln -sfn "../gateways/telegram" "$INSTALL_DIR/node_modules/kervan-telegram"
  ln -sfn "../gateways/web" "$INSTALL_DIR/node_modules/kervan-web"
  ln -sfn "../gateways/feishu" "$INSTALL_DIR/node_modules/kervan-feishu"
  ln -sfn "../gateways/whatsapp" "$INSTALL_DIR/node_modules/kervan-whatsapp"
fi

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
  cp -r "$SCRIPT_DIR/kervan-core/tests/fixtures/." "$INSTALL_DIR/fixtures/"
  echo "✓ DAG templates & fixtures → $INSTALL_DIR/fixtures/"
fi

# 7b. Sync Domain Skills Guide into workspace KERVAN.md
# Gate on presence, not the executable bit (#474): a tree extracted from an
# archive (zip, git checkout on a bit-dropping filesystem) loses the +x bit
# and the step silently skipped; invoking via bash is bit-independent.
if [ -f "$SCRIPT_DIR/scripts/sync-skills-catalog.sh" ]; then
  bash "$SCRIPT_DIR/scripts/sync-skills-catalog.sh" "$INSTALL_DIR/workspace/KERVAN.md"
  echo "✓ Domain Skills Guide synced → $INSTALL_DIR/workspace/KERVAN.md"
fi

# 8. Launcher functions
make_launcher() {
  local name="$1" target_subpath="$2" help="$3"
  cat > "$BIN_DIR/$name" << EOF
#!/bin/bash
# Kervan $name — $help
export KERVAN_HOME="\${KERVAN_HOME:-\$HOME/.kervan}"
export KERVAN_CORE_BIN="\$KERVAN_HOME/bin/kervan-core"
export KERVAN_TEAM_BIN="\$KERVAN_HOME/bin/kervan-team"
export PATH="\$KERVAN_HOME/bin:\$PATH"
# Exec the hoisted tsx bin directly: deterministic, no npx resolution or
# registry fallback.
exec "\$KERVAN_HOME/node_modules/.bin/tsx" "\$KERVAN_HOME/$target_subpath" "\$@"
EOF
  chmod +x "$BIN_DIR/$name"
  echo "✓ $name → $BIN_DIR/$name"
}

# CLI launcher (fast prebundled .mjs first, tsx fallback)
cat > "$BIN_DIR/kervan" << 'LAUNCHER'
#!/bin/bash
export KERVAN_HOME="${KERVAN_HOME:-$HOME/.kervan}"
export KERVAN_CORE_BIN="$KERVAN_HOME/bin/kervan-core"
export KERVAN_TEAM_BIN="$KERVAN_HOME/bin/kervan-team"
export PATH="$KERVAN_HOME/bin:$PATH"

if [ -f "$KERVAN_HOME/ts-ipc/dist/kervan.mjs" ]; then
  exec node "$KERVAN_HOME/ts-ipc/dist/kervan.mjs" "$@"
else
  exec "$KERVAN_HOME/node_modules/.bin/tsx" "$KERVAN_HOME/ts-ipc/cli.ts" "$@"
fi
LAUNCHER
chmod +x "$BIN_DIR/kervan"
echo "✓ kervan → $BIN_DIR/kervan"

# Other gateway launchers
make_launcher "kervan-tui"       "ts-ipc/tui/index.tsx"             "Rich terminal UI (ink)"
make_launcher "kervan-web"       "gateways/web/src/server.ts"       "Web browser chat"
make_launcher "kervan-telegram"  "gateways/telegram/src/gateway.ts" "Telegram bot gateway"
make_launcher "kervan-feishu"    "gateways/feishu/src/gateway.ts"   "Feishu bot gateway"
make_launcher "kervan-whatsapp"  "gateways/whatsapp/src/gateway.ts" "WhatsApp gateway"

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
  if grep -q "ExecStartPre.*mcp-servers" "$SYSTEMD_DIR/kervan.service" 2>/dev/null; then
    sed -i "/ExecStartPre=.*mcp-servers/d" "$SYSTEMD_DIR/kervan.service"
    echo "✓ Removed obsolete mcp-servers hook from kervan.service"
    echo "  Run: systemctl --user daemon-reload"
  fi
fi
if [ -f "$INSTALL_DIR/bin/mcp-servers" ]; then
  rm -f "$INSTALL_DIR/bin/mcp-servers"
  echo "✓ Removed obsolete $INSTALL_DIR/bin/mcp-servers (daemon manages MCP servers now)"
fi

echo ""
echo "═══════════════════════════════════════"
echo "  Installation complete!"
echo ""
echo "  Quick start:"
echo "    kervan              # terminal chat & fleet manager (/project, /team)"
echo "    kervan-team             # multi-agent team workbench & live cockpit"
echo "    kervan-tui          # rich terminal UI"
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
# docs/OPERATIONS_RUNBOOK.md "Enabling the Trust Gate".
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
echo "  Docs: ~/.kervan/docs/USAGE.md | ~/.kervan/docs/TEAMS.md"
echo "═══════════════════════════════════════"
