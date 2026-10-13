# Versioning & Release Discipline

## Goal

Establish coherent package versioning, a changelog, and a repeatable
release/tag flow for the monorepo.

## Research Findings

- Package versions are inconsistent and independent: `baoclaw-monorepo`
  1.0.0, `baoclaw-feishu`/`whatsapp` 0.1.0, `ts-ipc` (`baoclaw-cli`) 2.1.0.
- No CHANGELOG file; `_plan/` notes serve as ad-hoc ADRs but there is no
  user-facing release history.
- No git tags exist for releases (verify: `git tag` empty).
- Gateways are deployed via `start.sh` from a checkout — no built
  artifacts, so "release" means: tagged commit + changelog entry.

## Changes

1. **Adopt Keep a Changelog**: create root `CHANGELOG.md`; backfill the
   last few notable changes (telegram v2 migration, IPC consolidation)
   from `_plan/` history and git log.
2. **Version policy** (simple, no tooling):
   - Single monorepo version in root `package.json` is the source of
     truth; inner packages inherit (set them to match).
   - SemVer: breaking protocol change between core↔gateways = major,
     feature = minor, fix = patch.
3. **Tag convention**: `vX.Y.Z` annotated tags on release commits;
   document the flow in README or `docs/release.md`:
   bump version → changelog entry → commit → tag → push.
4. **Optional later**: changesets tooling if release cadence grows;
   explicitly not now (YAGNI).

## Verification

1. `git tag` shows the first release tag pointing at a commit whose
   changelog section matches.
2. Root + inner `package.json` versions identical.
3. Dry-run: simulate one release (bump → changelog → tag) on a branch.

## Consequences

- Downstream deployers can pin/check out a known-good tag instead of
  tracking master.
- Slight process overhead per release (~5 minutes), paid back by
  traceability.
