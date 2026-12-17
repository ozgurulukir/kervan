#!/bin/bash
# Kervan — Launch Script
# Usage: ANTHROPIC_API_KEY=sk-ant-... ./start.sh
#        OPENAI_API_KEY=sk-... ./start.sh
#
# Advanced:
#   ANTHROPIC_BASE_URL=https://your-proxy.com/v1
#   ANTHROPIC_API_PATH=""              # empty = base_url IS the endpoint (no /messages appended)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"

# Read api_type from config to decide which key to check
read_api_type() {
  local config="$HOME/.kervan/config.json"
  if [ -f "$config" ]; then
    if command -v node >/dev/null 2>&1; then
      local val
      val=$(node -e '
        try {
          const fs = require("fs");
          const c = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
          const profile = c.primary_profile && c.model_profiles ? c.model_profiles[c.primary_profile] : null;
          console.log(profile?.api_type || c.api_type || "anthropic");
        } catch (_) {
          console.log("anthropic");
        }
      ' "$config" 2>/dev/null)
      if [ -n "$val" ]; then
        echo "$val"
        return
      fi
    fi
    # Fallback to sed to extract api_type value: "api_type": "openai"
    local val
    val=$(sed -n 's/.*"api_type"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$config" | head -1)
    if [ -n "$val" ]; then
      echo "$val"
      return
    fi
  fi
  echo "anthropic"
}

API_TYPE=$(read_api_type)

# Check API key based on api_type
if [ "$API_TYPE" = "openai" ]; then
  if [ -z "${OPENAI_API_KEY:-}" ]; then
    echo "╔══════════════════════════════════════════════╗"
    echo "║  OPENAI_API_KEY is not set.                  ║"
    echo "║  (api_type is 'openai' in config.json)       ║"
    echo "║                                              ║"
    echo "║  Usage:                                      ║"
    echo "║    export OPENAI_API_KEY=sk-...              ║"
    echo "║    ./start.sh                                ║"
    echo "║                                              ║"
    echo "║  For custom API endpoint:                    ║"
    echo "║    export OPENAI_BASE_URL=https://...        ║"
    echo "╚══════════════════════════════════════════════╝"
    exit 1
  fi
else
  if [ -z "${ANTHROPIC_API_KEY:-}" ]; then
    echo "╔══════════════════════════════════════════════╗"
    echo "║  ANTHROPIC_API_KEY is not set.               ║"
    echo "║  (api_type is 'anthropic' in config.json)    ║"
    echo "║                                              ║"
    echo "║  Usage:                                      ║"
    echo "║    export ANTHROPIC_API_KEY=sk-ant-...       ║"
    echo "║    ./start.sh                                ║"
    echo "║                                              ║"
    echo "║  To use OpenAI instead:                      ║"
    echo "║    Set \"api_type\": \"openai\" in               ║"
    echo "║    ~/.kervan/config.json                    ║"
    echo "║    Then: export OPENAI_API_KEY=sk-...        ║"
    echo "╚══════════════════════════════════════════════╝"
    exit 1
  fi
fi

# Build Rust core if needed
BINARY="$SCRIPT_DIR/kervan-core/target/release/kervan-core"
if [ ! -f "$BINARY" ]; then
  echo "🔨 Building Rust core (first time, may take a minute)..."
  cd "$SCRIPT_DIR/kervan-core"
  if ! cargo build --release --locked; then
    echo "❌ Build failed"
    exit 1
  fi
  cd "$SCRIPT_DIR"
  echo "✓ Build complete"
fi

# The cargo artifact inherits the ambient umask (0775 under `umask 002`), and
# `verifyCoreBinary` refuses a group-writable binary — so `kervan skills` /
# `kervan trust` would refuse the very binary this script exports (#712).
chmod 0755 "$BINARY" 2>/dev/null || true

# Install TS workspace deps if needed
if [ ! -d "$SCRIPT_DIR/node_modules" ]; then
  echo "📦 Installing workspace dependencies..."
  cd "$SCRIPT_DIR"
  npm install --silent
fi

# Launch
export KERVAN_CORE_BIN="$BINARY"
cd "$SCRIPT_DIR"
if [ -f "$SCRIPT_DIR/ts-ipc/dist/kervan.mjs" ]; then
  exec node "$SCRIPT_DIR/ts-ipc/dist/kervan.mjs" "$@"
else
  exec npx tsx "$SCRIPT_DIR/ts-ipc/cli.ts" "$@"
fi
