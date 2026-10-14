# IPC Client Consolidation Plan

## Goal

Fix the three findings from the architecture analysis (score 79/100) by making
`ts-ipc` the single source of truth for JSON-RPC/UDS communication, and wiring
`baoclaw-feishu` / `baoclaw-whatsapp` onto it:

1. **Critical** — `IpcClient` implemented 3× (`ts-ipc/client.ts`,
   `baoclaw-feishu/src/ipcClient.ts`, `baoclaw-whatsapp/src/ipcClient.ts`);
   the two gateway copies are byte-identical to each other but already drifted
   from the shared one (no request timeouts).
2. **Warning** — daemon discovery + socket-path resolution duplicated across
   `baoclaw-feishu/src/daemon.ts`, `baoclaw-whatsapp/src/daemon.ts`,
   `ts-ipc/cli.ts`, `ts-ipc/tui/index.tsx` (and independently in Rust
   `baoclaw-core/src/main.rs`, out of scope for TS consolidation).
3. **Suggestion** — three classes named `IpcClient`; resolved by deletion of
   the two copies.

## Research Findings

- Gateways run via `npx tsx src/gateway.ts` — **no build step**, so relative
  imports across package directories work at runtime. Gateway tsconfigs have
  `rootDir: "src"`, which must be dropped so `tsc --noEmit` accepts
  `../../ts-ipc/*` imports.
- API surface actually used by gateways: `connect`, `request<T>`,
  `onNotification`, `onDisconnect`, `disconnect`, `connected`.
- Behavioral deltas between copies:
  - Shared client has a 30 s request timeout; gateway copies have none.
    Long-running RPCs (`specRun`, `taskCreate`) would break if gateways
    adopted the 30 s default → gateways must construct with timeouts
    disabled to preserve current behavior.
  - Shared client never resets `this.socket = null` on remote close →
    `connected` getter lies and reconnect is impossible. Must fix.
  - Shared client lacks `onDisconnect` / `connected`. Must add.
- `DaemonConnector` differs between gateways only in the fallback
  `session_id` tag (`'feishu'` vs `'whatsapp'`).

## Changes

### 1. `ts-ipc/client.ts` (extend, backward compatible)

- Constructor option `{ requestTimeoutMs?: number }` (default `30000`;
  `0` disables). `request()` uses it when no explicit timeout passed.
- Add `onDisconnect(handler): void` and `connected` getter.
- On socket `'close'`: set `socket = null`, reject pending, notify
  disconnect handlers (matches old gateway semantics, fixes reconnect).

### 2. `ts-ipc/daemon.ts` (new)

Move from the gateway daemons verbatim, parameterized by session tag:

- `DaemonInfo`, `getSocketDir()`, `resolveFixedSocket()`,
  `selectNewestDaemon()`, `DaemonConnector` with
  `constructor({ sessionTag })`.

### 3. `ts-ipc/index.ts`

Export the new module.

### 4. `baoclaw-feishu` / `baoclaw-whatsapp`

- Delete `src/ipcClient.ts` (both).
- Rewrite `src/daemon.ts` as a thin re-export +
  `createDaemonConnector()` bound to the package's session tag.
- Update imports in `gateway.ts`, `commands.ts`, plus whatsapp
  `media.ts`, `permission.ts` → `../../ts-ipc/index.js`.
- Drop `"rootDir"` from both tsconfigs.

### Out of scope (noted, not done)

- `ts-ipc/cli.ts` has its own richer discovery (cwd-hash sockets);
  migrating it is a follow-up.
- Rust core socket-path logic can't share TS code; documented only.

### 5. `baoclaw-telegram` (follow-up, done same day)

`baoclaw-telegram/src/gateway.ts` carried a third inline `IpcClient`
(107 lines) plus its own discovery helpers. Migrated onto the shared
modules:

- Deleted the inline class and `getSocketDir`/`getFixedSocket`/
  `discoverDaemons`/`selectNewestDaemon`; imports from `ts-ipc`.
- `connectToDaemon` kept local: Telegram overrides the initialize cwd
  via `BAOCLAW_TELEGRAM_CWD` and derives a richer `SessionState`
  (`resumed`/`messageCount`/`shared`) from the response — semantics the
  generic connector doesn't model.
- Both construction sites pass `{ requestTimeoutMs: 0 }` to preserve the
  old no-timeout behavior.
- Dropped `"rootDir"` from its tsconfig. Net −156 lines.

## Results

- Net −474 lines across the three gateways.
- All four packages typecheck clean; whatsapp test suite 39/39 pass.
- Runtime smoke test verified: NDJSON echo, notifications, per-request
  timeout, disabled-timeout mode, remote-close → `connected=false` +
  `onDisconnect` fires.

## Verification

1. `npm run typecheck` (ts-ipc) still passes.
2. `npx tsc --noEmit` in `baoclaw-feishu` and `baoclaw-whatsapp`.
3. `eslint` over changed files.
4. `code-tandem integration` matrix stays clean.

## Consequences

- Protocol/framing changes land in exactly one file.
- Gateways gain the timeout capability (opt-in via constructor) without
  behavior change by default.
- Socket-path convention changes require editing one TS module instead of five.

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol                      | As-Built Symbol / File | Status       | Notes                                                               |
| ----------------------------------- | ---------------------- | ------------ | ------------------------------------------------------------------- |
| `baoclaw-feishu/src/ipcClient.ts`   | `ts-ipc/client.ts`     | `SUPERSEDED` | Feishu gateway consumes shared `baoclaw-ipc` SSOT client directly   |
| `baoclaw-whatsapp/src/ipcClient.ts` | `ts-ipc/client.ts`     | `SUPERSEDED` | WhatsApp gateway consumes shared `baoclaw-ipc` SSOT client directly |
