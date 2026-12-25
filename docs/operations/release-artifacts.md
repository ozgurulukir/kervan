# Release Artifacts & Binary Install

[Home](../../README.md) > [operations](./README.md) > **Release Artifacts & Binary Install**

## Tag release artifacts

Pushing a `v*` tag runs three server-archive legs in
`.github/workflows/ci.yml`, each building all three Rust binaries with
`--locked` plus the `ui/dist` bundle, and failing if any binary is missing.
The binaries are one release unit — `install.sh` copies them together — so a
leg fails rather than publish a daemon without its team CLI or web gateway
(#574, #1278):

- `release-build` (Linux x86_64) creates the GitHub Release with
  `kervan-<ver>-x86_64-linux.tar.gz`, the bare `kervan-core` / `kervan-team`
  binaries, `release-metadata.txt`, and the first `SHA256SUMS.txt` (archive
  line plus the bare-binary lines).
- `release-macos` (macOS, native arch) merges its
  `kervan-<ver>-<arch>-macos.tar.gz` line into the same `SHA256SUMS.txt`.
- `release-windows` runs last (`needs: [release-build, release-macos]`, so
  the manifest merges stay sequential) and merges the
  `kervan-<ver>-x86_64-windows.zip` line in the same way.

Every archive has the same layout: `kervan-core`, `kervan-team`,
`kervan-web` at the root and `web/ui/` holding the built UI bundle
(`web\ui\` in the zip). The job permissions stay scoped per leg
(`contents: write` on the three release jobs only). The offline test
`scripts/release-artifacts.test.mjs` pins the artifact lists, the
missing-binary guard, the checksum merges and the permission scoping; it
never needs a tag, token or build.

**Installed name**: the Rust gateway keeps the name `kervan-web` — there is no
`kervan-web-rs` alias. The cutover point was #1235: the TS server and its
`~/.local/bin/kervan-web` tsx launcher were retired, and `install.sh` replaces
that path with a symlink to the installed Rust binary (the Windows installer
removes a stale `kervan-web.cmd` the same way), so the two surfaces cannot both
claim the command. Release archives therefore ship the binary under its final
installed name.

The tag-only `release-windows` job runs on `windows-latest`. It builds native
`.exe` binaries with `--locked`, bundles the CLI, packages them with
`scripts/package-windows.ps1`, checks the zip contains all three binaries
plus `kervan.mjs`, `INSTALL.txt`, `skills/` and `web/ui/index.html`, merges
the zip checksum (`Get-FileHash`) into `SHA256SUMS.txt`, uploads the zip as a
workflow artifact and attaches it to the same GitHub Release with
`gh release upload --clobber`.

Desktop bundles ride the same tag: `desktop.yml` triggers on `v*.*.*` tags,
and its tag-only `attach-release` job (the only job there holding
`contents: write`) downloads the per-OS bundle artifacts and attaches the
`.deb` / `.rpm` (Linux), `.dmg` and zipped `.app` (macOS), and `.msi` / NSIS
`.exe` (Windows) to the GitHub Release.

## Binary install (no build toolchain)

Operators can install or upgrade the server binaries without cargo or npm:

```bash
# Linux/macOS — latest release, or pin one:
bash scripts/install-release.sh [--version <ver>]
curl -fsSL -o install-release.sh https://raw.githubusercontent.com/ozgurulukir/kervan/master/scripts/install-release.sh
bash install-release.sh --version <ver>
```

```powershell
# Windows (PowerShell):
PowerShell -ExecutionPolicy Bypass -File scripts\install-release.ps1 [-Version <ver>]
```

Both scripts download the matching `kervan-<ver>-<target>` archive and
`SHA256SUMS.txt` from GitHub Releases, verify the archive's SHA-256 checksum
and **fail closed** on a missing archive, a missing checksum entry, or a
mismatch (nothing is installed). They then install the binaries atomically
(mode `0755` on POSIX, `.prev` backups kept for rollback) into
`$KERVAN_HOME/bin/` with links in `~/.local/bin/`, stage-and-swap `web/ui/`
into `$KERVAN_HOME/web/ui`, and remind you to restart any running
`kervan-core` / `kervan-web` service. The archives carry the daemon, team CLI
and web gateway only — the `kervan` chat CLI and the Telegram / WhatsApp /
Feishu gateways remain source-installed via `install.sh` / `install.ps1` due
to their Node/native patch dependencies.

Previous: [Release Guide](release-policy.md) | [Index](./README.md) | Next: [Windows Asset, Dry Run & Panic Policy](release-platforms.md)
