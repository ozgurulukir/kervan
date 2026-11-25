#!/bin/bash
# Kervan Feishu Gateway — startup script
# Usage:
#   ./start.sh              foreground (Ctrl+C to stop)
#   ./start.sh --daemon     background daemon
#   ./start.sh --debug      verbose logging
#   ./start.sh --stop       kill running daemon
#   ./start.sh --status     check if running
#   ./start.sh --logs       tail the log file
set -e
cd "$(dirname "$0")"

# Runtime paths live under the state root (#669): never a `/tmp` fallback, and
# never a hardcoded `$HOME/.kervan` that a relocated KERVAN_HOME would miss.
# `KERVAN_HOME` is trimmed here exactly as `brandHomeOpt()` trims it, so the
# script and the gateway can never disagree about which root they mean.
TRIM() { printf '%s' "$1" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//'; }
KERVAN_HOME_TRIMMED=$(TRIM "${KERVAN_HOME:-}")
HOME_TRIMMED=$(TRIM "${HOME:-}")
if [ -n "$KERVAN_HOME_TRIMMED" ]; then
  STATE_ROOT="$KERVAN_HOME_TRIMMED"
elif [ -n "$HOME_TRIMMED" ]; then
  STATE_ROOT="$HOME_TRIMMED/.kervan"
else
  echo "[feishu] ❌ No state root: set KERVAN_HOME or HOME" >&2
  exit 1
fi
PID_FILE="$STATE_ROOT/feishu-gateway.pid"
LOG_FILE="$STATE_ROOT/logs/kervan-feishu.log"
# Pre-#669 releases wrote `$HOME/.kervan-feishu.pid`. Fall back to it for one
# release so `--status`/`--stop` still see a gateway started by an older install
# instead of reporting it dead and inviting a second copy.
LEGACY_PID_FILE="${HOME_TRIMMED:+$HOME_TRIMMED/.kervan-feishu.pid}"
if [ ! -f "$PID_FILE" ] && [ -n "$LEGACY_PID_FILE" ] && [ -f "$LEGACY_PID_FILE" ]; then
  PID_FILE="$LEGACY_PID_FILE"
fi

# ── Commands ──

case "${1:-}" in
  --stop)
    if [ -f "$PID_FILE" ]; then
      PID=$(cat "$PID_FILE")
      if kill -0 "$PID" 2>/dev/null; then
        echo "[feishu] Stopping (PID=$PID)..."
        kill "$PID"
        rm -f "$PID_FILE"
        echo "[feishu] ✅ Stopped"
      else
        echo "[feishu] PID $PID not running — removing stale PID file"
        rm -f "$PID_FILE"
      fi
    else
      echo "[feishu] No PID file found — not running"
    fi
    exit 0
    ;;
  --status)
    if [ -f "$PID_FILE" ]; then
      PID=$(cat "$PID_FILE")
      if kill -0 "$PID" 2>/dev/null; then
        echo "[feishu] ✅ Running (PID=$PID)"
        echo "[feishu] Log: $LOG_FILE"
        exit 0
      else
        echo "[feishu] ⚠️ PID file exists but process dead"
        exit 1
      fi
    else
      echo "[feishu] ❌ Not running"
      exit 1
    fi
    ;;
  --logs)
    if [ -f "$LOG_FILE" ]; then
      tail -f "$LOG_FILE"
    else
      echo "[feishu] No log file yet"
    fi
    exit 0
    ;;
  --restart)
    "$0" --stop 2>/dev/null
    sleep 1
    exec "$0" "$2"
    ;;
esac

# ── Prerequisites ──

# Check lark-cli (the gateway spawns it for every message send / event stream)
if ! command -v lark-cli >/dev/null 2>&1; then
  echo "[feishu] ❌ lark-cli not found on PATH"
  echo "[feishu]    Install the official Lark CLI (larksuite/cli):"
  echo "[feishu]    https://github.com/larksuite/cli/releases  (known-good: v1.0.93)"
  echo "[feishu]    Then configure a profile named 'kervan' with your Feishu app:"
  echo "[feishu]    lark-cli profile add kervan   # app id/secret of your bot"
  exit 1
fi

# Check daemon socket
RUNTIME_SOCKET="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/kervan.sock"
if [ ! -S "$RUNTIME_SOCKET" ] && [ ! -S "/tmp/kervan-sockets/kervan.sock" ] && [ ! -S "/tmp/kervan.sock" ]; then
  echo "[feishu] ❌ No Kervan daemon found"
  echo "[feishu]    Start one with: kervan"
  echo "[feishu]    Or: cd kervan-core && cargo run -- --daemon"
  exit 1
fi

# Switch lark-cli profile
echo "[feishu] Switching to kervan profile..."
lark-cli profile use kervan >/dev/null 2>&1

# Restore profile on exit
ORIGINAL_PROFILE=$(lark-cli profile list --json 2>/dev/null | python3 -c "import sys,json; ps=[p for p in json.load(sys.stdin) if p.get('active')]; print(ps[0]['name'] if ps else 'cli_aa93ecb8aab9dbc1')" 2>/dev/null || echo "cli_aa93ecb8aab9dbc1")

cleanup() {
  echo ""
  echo "[feishu] Switching back to $ORIGINAL_PROFILE..."
  lark-cli profile use "$ORIGINAL_PROFILE" >/dev/null 2>&1 || true
}
trap cleanup EXIT

# ── Launch ──

FLAGS=""
FLAGS=()
for arg in "$@"; do
  case "$arg" in
    --debug|-d) FLAGS+=(--debug) ;;
    --daemon)   FLAGS+=(--daemon) ;;
  esac
done

echo "[feishu] Starting gateway${FLAGS[*]:+ ${FLAGS[*]}}..."
echo "[feishu] Log: $LOG_FILE"

if echo "$@" | grep -q -- "--daemon"; then
  # Background mode
  nohup npx tsx src/gateway.ts "${FLAGS[@]}" </dev/null >/dev/null 2>&1 &
  PID=$!
  echo "[feishu] Started daemon (PID=$PID)"
  echo "[feishu] Tail logs: ./start.sh --logs"
  echo "[feishu] Stop:       ./start.sh --stop"
  echo "[feishu] Status:     ./start.sh --status"
  # Don't wait — suppress trap output
  trap - EXIT
  disown $PID
else
  # Foreground mode
  exec npx tsx src/gateway.ts "${FLAGS[@]}"
fi
