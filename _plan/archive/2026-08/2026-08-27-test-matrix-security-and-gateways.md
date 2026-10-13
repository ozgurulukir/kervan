# Test Matrix: Security and Gateways

## Goal

Build a repeatable security regression suite for all inbound gateways and sensitive tools.

## Scope

- Unit tests for parsing, allowlists, rate limits, redaction, and path validation.
- Integration tests from inbound message through authorization, IPC, tool execution, and response.
- Negative tests for unauthorized users, malformed payloads, injection strings, and leaked secrets.
- Run the suite in CI with deterministic fixtures and no real credentials.

## Verification

1. Every gateway has authorized and unauthorized integration cases.
2. Sensitive tool calls are denied without permission approval.
3. Secret-scanning and redaction tests pass on every change.
4. Failures identify gateway, request, and authorization stage.

## Risks

Mock-only tests can miss wiring defects; retain real IPC and schema boundaries in integration tests.

## Deviation

- The repository already runs Rust tests, TypeScript typechecks, gateway tests,
  and Gitleaks in `.github/workflows/ci.yml`; no duplicate CI job was added.
- Feishu and Telegram gateway entrypoints start external consumers when imported,
  so their new authorization tests target pure boundary helpers instead of
  starting real gateway processes or using platform credentials.
- Full inbound-to-daemon integration remains dependent on a running daemon and
  provider-specific event fixtures; the existing `ts-ipc` tests retain the real
  NDJSON/IPC boundary without introducing live provider credentials.
