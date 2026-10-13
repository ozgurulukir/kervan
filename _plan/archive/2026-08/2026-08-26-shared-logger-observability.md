# Shared Logger + Observability

## Goal

Unify logging across the three gateways on one structured logger and add
minimal runtime observability (reconnect counters, last errors).

## Research Findings

- `baoclaw-feishu/src/log.ts` already implements a logger module
  (`logger`, `setLogLevel`, `setLogFile`) — de facto standard.
- `baoclaw-telegram/src/gateway.ts` uses 31 bare `console.log/warn/error`
  calls; whatsapp mixes both styles.
- Daemon discovery retry loops log via `console.warn` inside shared
  `ts-ipc/daemon.ts` — library code should not write to console directly.
- Observability today: daemon metadata JSON files exist; no counters,
  no metrics, no structured output.

## Changes

1. Move `log.ts` into `ts-ipc/logger.ts`; export from index.
2. Replace all `console.*` in gateways with the shared logger:
   - telegram gateway (31 sites)
   - whatsapp gateway (audit needed)
   - `ts-ipc/daemon.ts` retry warnings → injectable log function or
     logger import.
3. Structured output mode: JSON lines when `BAOCLAW_LOG_FORMAT=json`,
   human-readable otherwise. Fields: `ts`, `level`, `component`
   (`feishu`/`telegram`/`whatsapp`/`ts-ipc`), `msg`.
4. Minimal observability hooks in `DaemonConnector`:
   - `reconnectCount`, `lastDisconnectError`, `lastConnectAt` exposed as
     getters; surfaced by each gateway's `--status` path where present.

Out of scope: Prometheus/metrics endpoints (record only if a real need
emerges — YAGNI).

## Verification

1. All three gateways boot with zero direct `console.*` calls
   (`grep -rn "console\." baoclaw-{feishu,telegram,whatsapp}/src` → only
   logger module internals).
2. `BAOCLAW_LOG_FORMAT=json ./start.sh --debug` emits parseable JSON lines.
3. Existing tests + typechecks stay green.

## Consequences

- Log aggregation/filtering becomes possible per component and level.
- Gateway behavior changes are limited to log routing; message text kept
  identical to ease diff review.
