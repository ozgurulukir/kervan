# Features: Runtime Wiring Audit

## Goal

Ensure README-listed features are connected to the real production query path.

## Scope

- Trace model router, fallback, telemetry, permission, workflow, and evolution calls from IPC requests.
- Remove or label modules that are only library-level implementations or test fixtures.
- Add one end-to-end test per user-facing feature.
- Verify CLI, Telegram, WhatsApp, and Feishu command parity where promised.

## Verification

1. Each documented command reaches a live handler and returns actionable errors.
2. Model routing and permissions affect real tool/query execution.
3. Telemetry records the documented event classes.
4. Feature status is classified as stable, experimental, or unavailable per client.

## Risks

Some features may be intentionally client-specific; documentation must state that explicitly.

## Deviation

- The runtime IPC router already exposes handlers for model routing, fallback,
  telemetry, permissions, workflows, evolution, and gateway commands; this
  work added boundary tests and traced the existing production path rather than
  duplicating handlers.
- Pure gateway authorization and command tests were added for Telegram and
  Feishu, while WhatsApp's existing allowlist/rate-limit suite was retained.
- A full provider-to-daemon end-to-end test for every documented command was not
  added because gateway modules start external provider consumers at import
  time. The existing IPC protocol/router tests cover the real schema boundary;
  provider-backed tests remain a follow-up using deterministic provider event
  fixtures.
