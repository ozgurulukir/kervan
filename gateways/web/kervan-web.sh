#!/bin/bash
# Kervan kervan-web — Web browser chat
KERVAN_HOME="${KERVAN_HOME:-$HOME/.kervan}"
export KERVAN_CORE_BIN="$KERVAN_HOME/bin/kervan-core"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SERVER_SCRIPT="$KERVAN_HOME/gateways/web/src/server.ts"
if [ ! -f "$SERVER_SCRIPT" ] && [ -f "$SCRIPT_DIR/src/server.ts" ]; then
  SERVER_SCRIPT="$SCRIPT_DIR/src/server.ts"
fi

if [ -f "$KERVAN_HOME/node_modules/.bin/tsx" ]; then
  exec "$KERVAN_HOME/node_modules/.bin/tsx" "$SERVER_SCRIPT" "$@"
elif [ -f "$SCRIPT_DIR/../../node_modules/.bin/tsx" ]; then
  exec "$SCRIPT_DIR/../../node_modules/.bin/tsx" "$SERVER_SCRIPT" "$@"
else
  exec npx --prefix "$KERVAN_HOME" tsx "$SERVER_SCRIPT" "$@"
fi
