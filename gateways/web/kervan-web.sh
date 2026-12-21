#!/bin/bash
# Kervan kervan-web — Web browser chat.
# The Rust gateway is the runtime since #1235; the Node/TS server is retired.
set -euo pipefail
KERVAN_HOME="${KERVAN_HOME:-$HOME/.kervan}"
export KERVAN_CORE_BIN="$KERVAN_HOME/bin/kervan-core"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"

# The installed binary wins; a local workspace build is the developer path.
# .cargo/config.toml keeps Cargo output under kervan-core/target/.
for candidate in \
  "$KERVAN_HOME/bin/kervan-web" \
  "$ROOT_DIR/kervan-core/target/release/kervan-web" \
  "$ROOT_DIR/kervan-core/target/debug/kervan-web"; do
  if [ -x "$candidate" ]; then
    exec "$candidate" "$@"
  fi
done

echo "kervan-web: Rust binary not found. Build it with:" >&2
echo "  cargo build --release --locked -p kervan-web" >&2
exit 1
