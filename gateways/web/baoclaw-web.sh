#!/bin/bash
# BaoClaw baoclaw-web — Web browser chat
BAOCLAW_HOME="${BAOCLAW_HOME:-$HOME/.baoclaw}"
export BAOCLAW_CORE_BIN="$BAOCLAW_HOME/bin/baoclaw-core"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SERVER_SCRIPT="$BAOCLAW_HOME/gateways/web/src/server.ts"
if [ ! -f "$SERVER_SCRIPT" ] && [ -f "$SCRIPT_DIR/src/server.ts" ]; then
  SERVER_SCRIPT="$SCRIPT_DIR/src/server.ts"
fi

if [ -f "$BAOCLAW_HOME/node_modules/.bin/tsx" ]; then
  exec "$BAOCLAW_HOME/node_modules/.bin/tsx" "$SERVER_SCRIPT" "$@"
elif [ -f "$SCRIPT_DIR/../../node_modules/.bin/tsx" ]; then
  exec "$SCRIPT_DIR/../../node_modules/.bin/tsx" "$SERVER_SCRIPT" "$@"
else
  exec npx --prefix "$BAOCLAW_HOME" tsx "$SERVER_SCRIPT" "$@"
fi
