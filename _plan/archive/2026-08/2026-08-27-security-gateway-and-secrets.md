# Security: Gateway and Secret Handling

## Goal

Guarantee fail-closed authorization and safe credential handling across gateways.

## Scope

- Test empty, missing, malformed, and populated allowlists for Telegram, WhatsApp, and Feishu.
- Verify every inbound message passes authorization before work is scheduled.
- Enforce restrictive permissions on gateway credentials and config files.
- Add CI secret scanning and regression fixtures that cannot match real token formats.
- Mask secrets in logs, errors, telemetry, and exported trajectories.

## Verification

1. Unauthorized messages receive no response and trigger no agent work.
2. Missing authorization configuration prevents gateway startup.
3. Fresh credentials are written with documented permissions.
4. CI detects a scratch secret and accepts synthetic non-secret fixtures.

## Risks

Stricter defaults may require operators to configure allowlists before upgrading.

## Deviation

- The secret-scanning CI job already existed in `.github/workflows/ci.yml`, so it
  was verified rather than added again.
- WhatsApp previously warned on an empty `allowFrom` and continued startup. It
  now fails closed, and invalid/empty hot-reloaded allowlists are ignored.
- Telegram previously accepted a non-empty allowlist containing non-numeric
  values; it now filters to safe integer chat IDs before the startup check.

## Implementation Status

- Telegram and Feishu reject missing or empty allowlists before starting.
- WhatsApp now rejects missing, empty, or invalid `allowFrom` before starting.
- WhatsApp hot-reload ignores an empty or invalid allowlist.
- Shared config permissions are restricted to owner-read/write when the platform
  supports POSIX file modes; WhatsApp auth already uses `0700`/`0600`.
- Proxy URLs and QR data are no longer written to WhatsApp logs.
- Regression tests cover missing WhatsApp config and malformed allowlist entries.
- CI secret scanning was verified with `gitleaks`; no leaks were found.

## Verification Notes

- Typechecks passed for `ts-ipc`, Telegram, WhatsApp, and Feishu.
- Gateway test suites passed: WhatsApp `41/41`, Telegram `7/7`, Feishu `5/5`.
- The repository-wide gitleaks scan passed across 536 commits.
- Live Telegram, WhatsApp, and Feishu API smoke tests were not run because they
  require real external credentials and connected services.
