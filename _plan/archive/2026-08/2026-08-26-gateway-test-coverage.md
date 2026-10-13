# Test Coverage: feishu + telegram Gateways

## Goal

Give `baoclaw-feishu` and `baoclaw-telegram` their first test suites,
covering the pure logic that currently has zero coverage.

## Research Findings

- whatsapp gateway is the model: 39 tests across formatter, allowlist,
  messageQueue, rateLimiter (incl. property-based via fast-check).
- feishu/telegram have no `*.test.ts` files and no test script in
  package.json.
- High-value pure functions with no platform dependency:
  - `splitMessage()` in `baoclaw-telegram/src/gateway.ts` (4096-char
    splitting, newline-aware) — needs extraction to its own module first
    (currently inline in the 1600-line gateway file).
  - Command parser/registry (`parseCommand`, `isRegisteredCommand`,
    `dispatchCommand`) — duplicated per gateway, ideal shared-test target.
  - `formatForWhatsApp`-equivalents: feishu `formatter.ts`, telegram
    formatting helpers.
- IPC client integration testing pattern proven in a smoke test:
  in-process `net.Server` speaking JSON-RPC over UDS, asserting echo /
  notifications / timeout / disconnect behavior. Candidate location:
  `ts-ipc/client.test.ts`.

## Changes

1. Add `"test": "npx tsx --test src/**/*.test.ts"` to both gateways'
   package.json.
2. Extract `splitMessage` from telegram gateway into
   `baoclaw-telegram/src/messageSplitter.ts`; re-export for gateway use;
   write unit tests incl. edge cases (exact 4096, no-breakpoint long
   words, emoji boundary).
3. Write formatter tests for feishu (`formatter.ts`) mirroring
   whatsapp's `formatter.test.ts` structure.
4. Add `ts-ipc/client.test.ts` with the UDS smoke-test scenarios:
   NDJSON framing, response correlation, notification dispatch,
   per-request timeout, disabled timeout, remote close →
   `connected=false` + `onDisconnect`.
5. Register all three test commands in the CI plan's job.

## Verification

1. `npx tsx --test` green in all three packages.
2. Coverage sanity: splitMessage branches exercised (mutation spot-check:
   break a branch → a test fails).

## Consequences

- Gateway refactors become safe; the command-parser triplication becomes
  visible as a future consolidation target.
- Gateway files shrink slightly as logic moves to testable modules.
