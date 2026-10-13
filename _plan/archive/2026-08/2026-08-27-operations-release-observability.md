# Operations: Observability and Supportability

## Goal

Make failures diagnosable while keeping user data and secrets private.

## Scope

- Standardize structured logs, severity, correlation IDs, and component names.
- Add daemon health/status, startup diagnostics, and crash reporting guidance.
- Define local telemetry retention, opt-in/opt-out behavior, and redaction rules.
- Add bounded log rotation and disk-usage warnings.

## Verification

1. Operators can diagnose startup, IPC, API, gateway, cron, and tool failures.
2. Logs never contain API keys, bot tokens, full prompts, or file contents by default.
3. Telemetry can be disabled and deleted without breaking core operation.
4. Documentation includes support commands and known limitations.

## Risks

More diagnostics can increase disk use and privacy exposure unless retention is bounded.

## Deviation

- TypeScript logger output now redacts common bearer/API-key/secret/password
  patterns and rotates at 5 MiB with three retained files. Existing Rust
  stderr redirection is not converted to structured JSON in this change.
- Telemetry is already local SQLite and exposes aggregate/status commands, but a
  complete opt-out/delete command and retention vacuum policy are not yet wired
  into the CLI; adding them requires a daemon configuration/API decision.
- Provider-specific crash reports and desktop support flows remain documented
  manual operations because they require platform/provider context unavailable
  in deterministic CI.
