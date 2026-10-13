# Operations: Build and Release Readiness

## Goal

Produce reproducible, verifiable releases that operators can install and roll back.

## Scope

- Add Rust format, clippy, tests, and release-build checks to CI.
- Add TypeScript typecheck, lint, tests, dependency, and secret checks.
- Validate clean-machine installers and generated artifacts.
- Define version compatibility between daemon, `ts-ipc`, and gateways.
- Publish supported-platform, upgrade, rollback, and migration procedures.

## Verification

1. A tagged release passes all required checks from a clean checkout.
2. Artifacts include version and commit metadata.
3. Upgrade and rollback work with existing sessions and configuration.
4. Incompatible daemon/client combinations fail with actionable messages.

## Risks

Changing release packaging may expose undocumented deployment assumptions; test from fresh machines.

## Deviation

- CI now triggers on semver tags, verifies Cargo/package/tag version equality,
  performs a locked release build, and uploads a binary plus commit/platform
  metadata. The current repository has no signed package/repository release
  publisher, so artifact publication remains a GitHub Actions artifact.
- Existing installers are platform-specific scripts and are not executed on a
  clean machine in this environment; upgrade/rollback guidance is documented,
  but installer execution remains a manual release-gate step.
- The daemon currently exposes Unix IPC and does not provide a compatible
  Windows transport; Windows packaging compatibility remains explicitly
  unsupported until that transport is implemented.
- `protocol_version` is optional so existing clients that predate the handshake
  can still connect; clients that send an unknown version fail with an actionable
  RPC error. Making the field mandatory would be a breaking migration and is
  deferred to the next protocol-major release.
