# Reliability: Cron and Persistent State

## Goal

Prevent duplicate, lost, or corrupted scheduled work and persistent state.

## Scope

- Test interval, daily, weekly, disabled, invalid, and timezone behavior.
- Define duplicate-run behavior across daemon restart and slow jobs.
- Add atomic writes, controlled errors, and recovery for cron/session/telemetry files.
- Add per-job timeout, cancellation, and bounded result storage.

## Verification

1. A job fires at most once per intended schedule window.
2. Restart does not lose enabled jobs or execute them unexpectedly twice.
3. Interrupted writes leave the previous valid state recoverable.
4. Disk-full and malformed-state errors are actionable and non-panicking.

## Risks

Changing scheduling semantics may affect existing `cron.json` users; document migrations.

## Deviation

- Existing scheduling supports interval, daily, and weekly UTC schedules; this
  change preserves those semantics and adds overflow rejection rather than
  introducing a new timezone or cron-expression migration.
- Cron state writes now create the parent directory and use temp-file-plus-rename
  atomic replacement. Remove/toggle/result persistence APIs retain their existing
  non-fallible signatures, but persistence failures are logged with actionable
  context; adding a public error result would be an API change for IPC callers.
- Per-job execution timeout and process cancellation are not added here because
  `CronManager` receives an opaque `JoinHandle<String>` factory and has no safe
  cancellation contract for the underlying query engine. This remains a
  follow-up requiring an explicit deadline/cancellation API.
