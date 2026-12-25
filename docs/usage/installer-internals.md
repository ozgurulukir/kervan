# What install.sh Installs

[Home](../../README.md) > [usage](./README.md) > **What install.sh Installs**

## Contents

- [What `install.sh` installs, and where (#372)](#what-installsh-installs-and-where-372)
- [What a reinstall removes, not just rewrites (#773)](#what-a-reinstall-removes-not-just-rewrites-773)
- [Prune controls, retired gateways, and totals (#778)](#prune-controls-retired-gateways-and-totals-778)
- [The skills step](#the-skills-step)
- [Overriding a built-in skill safely](#overriding-a-built-in-skill-safely)

## What `install.sh` installs, and where (#372)

`./install.sh` builds the Rust core and then lays everything into
`${KERVAN_HOME:-$HOME/.kervan}`:

| `bin/kervan-core`, `bin/kervan-team` | Rust daemon/team binaries, installed `0755` |
| `bin/*.prev` | the binary each install replaced (manual rollback) |
| `ts-ipc/`, `gateways/*` | CLI bundle + gateway sources |
| `skills/` | the first-party built-in skills (see below) |
| `skills/.kervan-bundled.json` | installer marker (provenance + edit protection) |
| `fixtures/` | DAG templates used by the test suite |
| `workspace/` | isolated scratchpad workspace (`chmod 700`) |
| `docs/` | documentation copies |

The binaries are installed by `scripts/install-binary.sh`: a staged copy, `chmod 0755`, then a rename, with the replaced file kept as `<binary>.prev`. The mode is fixed rather than derived from your `umask` on purpose — the CLI's `verifyCoreBinary` refuses a group- or other-writable binary and tells you to `chmod go-w` it, so an installer that honoured `umask 002` would ship a tree its own CLI rejects (#712). To roll back, `mv` the `.prev` file over its successor.

### What a reinstall removes, not just rewrites (#773)

The copy rules and the prune that follows them both live in
`scripts/install-workspace-pkg.sh` (`install.sh` calls it once per workspace
package). They share one file on purpose: the list that drives the copy is the
list the prune compares against, so "installed" and "allowed to stay" cannot
drift apart. The reason they must not drift is that `cp`/`cp -r` only ever
merges — a file deleted upstream would survive every future install, and a
surviving _module_ is not inert: ESM/TS resolution never consults the repo, so
a stale copy can satisfy an import the repo has already deleted and boot fine
while a fresh checkout could not. That fails toward a false green, so each
package is installed from an explicit set and everything else under it is
removed:

| In the install set                                                                                                                                | Removed from the destination                                                                                                                           |
| ------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `*.ts` / `*.tsx` / `*.d.ts`, excluding `*.test.ts` and `*.test.tsx`, and excluding anything under `node_modules/` or `dist/`                      | test files a pre-#773 installer left behind, retired modules, pre-rebrand scripts                                                                      |
| `package.json`, `tsconfig.json`                                                                                                                   | local tool state (`.mimosa/`), files the repo no longer ships                                                                                          |
| `public/`, `scripts/`, `patches/` — copied wholesale, so whatever they hold is in the set (a `*.test.ts` under `scripts/` is therefore installed) | —                                                                                                                                                      |
| `dist/` — the destination copy is deleted first and rebuilt                                                                                       | a `dist/` the repo has stopped shipping (the launcher prefers `ts-ipc/dist/kervan.mjs` when present, so it would otherwise keep running an old bundle) |

`node_modules/` is outside the set: the enumeration sees it, the prune removes
nothing inside it. The
per-workspace tree (`gateways/web/node_modules/jsdom` and friends) is deleted and
re-mirrored by `scripts/install-ts-deps.sh` on every install — that mirror is
unconditional, unlike the root tree's, which is refreshed only when the lockfile
moved or the tree is missing. So a stale dependency is replaced by the mirror,
not reported line by line.

A leftover that cannot be removed (root-owned residue from an earlier install,
a read-only directory) is reported as `⚠️  could not remove …` and the install
continues: failing the whole run over a stale file is worse than leaving it, and
the summary line then reads `(pruned N stale file(s), M could not be removed)`.
Two other failure kinds are named in the same summary instead of aborting the
install: `M could not be removed` (a leftover the operator has to fix) and
`some paths unreadable` (part of the package could not be enumerated, so stale
files may remain there — the warning on stderr says which package). Both can
appear together.

An interrupt (`Ctrl-C`, `SIGTERM`) ends the run with status 130 rather than
resuming it: the prune's membership list lives in a temp file, so continuing
after cleanup would delete the files it was meant to keep. Nothing is rolled
back, and the next run recomputes the same set, so re-running converges. The
emptied-directory pass is best effort and never touches `node_modules`. Every
removal
prints `  pruned stale <package>/<path>` (two leading spaces) and the package
summary becomes `✓ <package> → <dst> (pruned N stale file(s))`, so a log answers
"why is this file gone". A reinstall where nothing changed prints neither: the
set and the destination already agree.

What is installed is therefore predictable from one place: anything under a
workspace package that is _not_ in the table above is absent after an install,
whether upstream still has it or not.

### Prune controls, retired gateways, and totals (#778)

`./install.sh` accepts three flags. An unrecognised argument is rejected with a
`usage:` line instead of being silently ignored, so a typo cannot quietly turn
into a full deleting install:

| Flag                                      | Effect                                                           |
| ----------------------------------------- | ---------------------------------------------------------------- |
| `--force-deps` (`--reinstall-deps`, `-f`) | refresh the dependency trees (unchanged)                         |
| `--dry-run`                               | print every removal with a `(dry run)` suffix and remove nothing |
| `--no-prune`                              | skip the removals; report how many files would have been removed |

Both prune flags govern the removals only: the install still copies sources
and rebuilds `dist/`. They reach `scripts/install-workspace-pkg.sh` as
`KERVAN_INSTALL_DRY_RUN=1` / `KERVAN_INSTALL_NO_PRUNE=1`; the per-package
summary becomes `(dry run: N stale file(s) would be pruned)` or
`(skipped N stale file(s))` respectively.

A gateway the repo no longer ships is pruned as well. After the five workspace
copies, `scripts/install-prune.mjs` walks `$KERVAN_HOME/gateways/*` and removes
a directory only when it is **not** one of `telegram`, `web`, `feishu`,
`whatsapp` **and** its `package.json` `name` starts with `kervan-` — the marker
that an installer, not you, created it. A neighbour with any other package
name, or a directory with no readable manifest, is left alone. Removals are
reported as `  pruned stale gateways/<name>` with the same `(dry run)` suffix
or no-prune census as file prunes. The older flat `$KERVAN_HOME/kervan-*`
cleanup is unchanged.

Totals are not parsed from the human-facing summaries. Each helper appends a
machine-readable `files=… gateways=… stuck=… unreadable=…` line to a temporary
side-channel file, and the final banner prints one aggregate after
`Installation complete!`:

```text
  Prune totals: 3 stale file(s) removed, 1 retired gateway(s) removed, 0 could not be removed, 0 unreadable
```

In dry-run/no-prune mode the same line says `would be removed` / `skipped`
and carries the `(dry run)` / `(no prune)` marker. `could not be removed` and
`unreadable` are carried through from the per-package summaries.

### The skills step

Step 7 no longer `cp -r`s the tree. It runs the same installer the Windows
path uses:

```bash
KERVAN_HOME="$INSTALL_DIR" kervan-core skills install --bundled \
  --source "$SCRIPT_DIR/.kervan/skills"
```

So a reinstall **keeps your edits**: a bundled skill you modified is skipped
and backed up under `skills/.bundled-backup/<timestamp>/`, and the rest is
reported as `builtin` in `kervan skills status`. `--force-bundled` overwrites
everything:

```bash
~/.kervan/bin/kervan-core skills install --bundled \
  --source ~/.kervan/skills-cache --force-bundled   # or point at a fresh checkout
```

If the subcommand itself fails (e.g. a broken binary), `install.sh` prints a
loud `⚠️` block and only seeds `skills/` with `cp -R` **when that root is empty
or absent**. A populated root is left untouched (it warns and skips, exactly
like `deploy/windows/install.ps1`), so a failed upgrade can no longer silently
destroy your skills. **In that fallback path there is no marker**: skill-edit
protection and provenance are NOT active. Re-run the installer once the cause is
fixed.

`skills install --bundled` itself is hardened (#377, #379): it holds
`skills/.kervan-bundled.lock` for the whole run, stages every skill in
`<name>.kervan-stage-<pid>` before renaming it into place (an interruption or a
second concurrent run leaves each skill either the old content, absent for an
instant, or the new content — never truncated and never a mix of the two), and
refuses — non-zero exit, marker byte-identical — when the `--source` tree yields
no skills at all. If a run is interrupted after the skills were swapped in but
before the marker was rewritten, the next run notices that the content on disk
is already the shipped content, records it and reports `current`, so a crash
never freezes a skill behind a false `preserved`.

### Overriding a built-in skill safely

Put your version at `<repo>/.kervan/skills/<name>/SKILL.md` (project scope wins
over the brand-home copy), or run the installer with `--force-bundled` and
accept that later reinstall is not protected for that entry.

Previous: [Further Documentation](further-documentation.md) | [Index](./README.md) | Next: [Desktop Shell (Experimental)](desktop-shell.md)
