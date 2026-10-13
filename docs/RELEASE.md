# Release Guide

## Version Policy

BaoClaw uses one monorepo version. The root `package.json` is the source of
truth, and every workspace package manifest uses the same version. The root
`package-lock.json` is the only Node lockfile (single npm workspace root);
per-package lockfiles no longer exist.

Releases use calendar versioning (`YYYY.MM.DD`, e.g. `2026.10.13`), dated to
the release day; versions followed Semantic Versioning through 2.1.0. A
`YYYY.MM.DD` string is a valid npm semver triple, so the release flow below is
unchanged. Breaking changes are called out in the `CHANGELOG.md` entry rather
than encoded in the version number.

## Release Flow

1. Update the version in the root and all workspace manifests with `npm version
YYYY.MM.DD --no-git-tag-version --workspaces --include-workspace-root`.
2. Update the matching `CHANGELOG.md` section and verify the root
   `package-lock.json` agrees.
3. Run `npm run verify-all` and the gateway test commands.
4. Commit the version and changelog changes.
5. Create an annotated tag: `git tag -a vYYYY.MM.DD -m "BaoClaw vYYYY.MM.DD"`.
6. Push the commit and tag together: `git push origin HEAD vYYYY.MM.DD`.

Do not create a tag before the release commit is reviewed. Existing release
tags are immutable; publish a new dated version when a release needs correction.

## Supported Platforms and Recovery

- Linux and macOS are supported for the Rust daemon and Unix-socket IPC.
- Windows installation scripts exist, but daemon IPC currently requires a Unix
  transport; Windows is not a supported daemon platform until named-pipe IPC is
  implemented.
- Before upgrading, preserve `~/.baoclaw/config.json`, `cron.json`, session
  files, and the current commit hash. The daemon migrates compatible state on
  startup; malformed files are reported and are not overwritten automatically.
- To roll back, stop the daemon, restore the previous binary and configuration
  backup, then restart. Keep the newer state backup until the old version has
  resumed successfully.
- For support diagnostics, collect `baoclaw --version`, daemon status output,
  the platform-context artifact, and redacted logs. Do not attach prompts,
  credentials, session files, or raw provider responses.

## Dry Run

To rehearse the flow, use a temporary branch and a date version:

```bash
git switch -c release-dry-run
npm version 2026.10.14 --no-git-tag-version --workspaces --include-workspace-root
git diff -- package.json */package.json package-lock.json
git switch -
git branch -D release-dry-run
```

## See also

- [Operations runbook](OPERATIONS_RUNBOOK.md)
