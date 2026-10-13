# Documentation: Runbooks and Limitations

## Goal

Give users and operators reliable procedures for setup, failure recovery, and safe usage.

## Scope

- Document installation prerequisites and clean-machine verification.
- Add runbooks for stale sockets, daemon restart, gateway authorization, cron recovery, and corrupted state.
- Document sandbox limitations, direct execution risks, data retention, and credential storage.
- Keep README focused on overview; move detailed procedures to `docs/`.

## Verification

1. Each runbook is executable from a clean checkout and contains expected output.
2. Commands match current CLI names, paths, and platform behavior.
3. Failure messages point to the relevant runbook.
4. Markdown linting and link checks pass.

## Risks

Runbooks must be versioned with the behavior they describe or they will quickly drift again.

## Deviation

- Added one consolidated `docs/OPERATIONS_RUNBOOK.md` rather than separate
  documents for each incident class, keeping procedures discoverable and
  versioned together.
- Commands are verified against the current Linux/macOS service and CLI paths;
  provider gateway smoke tests still require manual credentials and are not
  executed from CI.
- Native Windows daemon operation remains unsupported because IPC currently
  uses Unix sockets; WSL2 is the documented Windows path.
