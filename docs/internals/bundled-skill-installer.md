# Bundled-Skill Installer

[Home](../../README.md) > [internals](./README.md) > **Bundled-Skill Installer**

## Contents

- [Bundled-skill installer (#372)](#bundled-skill-installer-372)
- [Algorithm](#algorithm)
- [Crash, concurrency and empty-source hardening (#377)](#crash-concurrency-and-empty-source-hardening-377)
- [Marker schema](#marker-schema)
- [Consuming the marker in the prompt (#372)](#consuming-the-marker-in-the-prompt-372)

## Bundled-skill installer (#372)

`kervan-core skills install --bundled --source <dir> [--force] [--json]`
subcommand, implemented in `kervan-core/src/skills_install.rs` (pure algorithm)
and `kervan-core/src/skills_cli.rs` (flag parsing + report rendering). Both
platform installers call it; **neither reimplements it** —
`install.sh` step 7 and `deploy/windows/install.ps1` step 2b only pass
`--source`/`KERVAN_HOME` and relay the exit code.

### Algorithm

1. Resolve target = `<state root>/skills` via `brand::state_dir("skills")`;
   the state root is `KERVAN_HOME` when set (trimmed, blank = unset), else
   `$HOME/.kervan` under `HOME`/`USERPROFILE`, so the installer always pins
   `KERVAN_HOME` to the exact root it means — and with none of them set there
   is no target and the install is refused (#669).
2. Read the marker fail-soft (`read_marker_fail_soft`): absent/unparsable →
   treat every on-disk entry as user-owned.
3. Enumerate the source tree: each directory (with `SKILL.md`) is a
   `kind: "dir"` skill, each top-level `*.md` is a `kind: "file"` skill.
4. Per entry, compare three hashes (source / marker / on-disk):
   - no on-disk entry → **install**,
   - on-disk == marker (unmodified) and source == on-disk → **current** (no
     write),
   - on-disk == marker (unmodified) and source != on-disk → **install**
     (upgrade in place),
   - on-disk != marker but source == on-disk → **adopt** (#379): an interrupted
     run already swapped the shipped content in and died before the marker was
     rewritten, so nothing is copied and the shipped digest is recorded; reports
     **current**. Only reachable for a name the marker knows — an unmarked entry
     stays a **conflict** even when its bytes match,
   - on-disk != marker and source != on-disk (operator edit) → **preserve**:
     skip + copy to `skills/.bundled-backup/<UTC ts>/<name>`, old marker entry
     kept,
   - on-disk exists but is not in the marker → **conflict**: left untouched,
   - `--force` → **forced**: back up then overwrite.
5. Write the marker atomically (temp file + rename) with the source hashes of
   everything it now owns.

### Crash, concurrency and empty-source hardening (#377)

`decide()` classifies purely by content hash, so it cannot distinguish the
installer's own partial write from an operator edit — the writer must therefore
never publish a partial entry:

- the whole run holds `<KERVAN_HOME>/skills/.kervan-bundled.lock`
  (`flock(2)` on unix, released by the kernel if the process dies; a no-op on
  non-unix targets, where stage+rename alone carries the guarantee). A second
  run waits up to 10s and then fails with the lock path — it never interleaves;
- each skill is copied into a sibling `<name>.kervan-stage-<pid>` (dir) or
  `<name>.md.kervan-stage-<pid>` (flat) and then `rename`d into place, so the
  live entry is always the old content, absent for an instant, or the new
  content — never a mix of the two. An existing directory skill is renamed to
  `<name>.old-<pid>` first (and restored if the swap fails), which is where that
  sub-millisecond absent window comes from (`RENAME_EXCHANGE` is not used); the
  content is always installer-owned, so the next run restores or re-installs it.
  A flat skill is renamed straight over the file (atomic on POSIX and NTFS), so
  it has no window at all;
- the marker is written once, after the swaps, so a crash in between leaves the
  shipped content on disk with the previous digest recorded. The next run
  repairs that skew instead of misreading it as an operator edit: when the
  marker _has_ an entry for the name and the on-disk content equals the shipped
  content, the run **adopts** it — records the shipped digest, copies nothing,
  reports `current` — and later releases upgrade normally (#379). An entry the
  marker does not know is still a `conflict` even if its bytes match, so a
  user-authored skill is never silently adopted;
- remnants of a crashed run (`*.kervan-stage-<pid>` / `*.old-<pid>`) are swept
  at the start of the next run, so the garbage can neither accumulate nor become
  a visible skill. The sweep is ownership-checked (#390): a remnant is only
  removed when the entry name it shadows is a source skill of this run or a name
  the marker already records, so an operator skill literally called
  `alpha.old-1234` (or a flat `beta.md.kervan-stage-1234`) is left alone. Every
  removal is logged — `kervan skills install: swept leftover '<path>'`;
- a source tree that yields **zero** skills is a hard error and writes nothing
  (no marker, no skills), because an empty marker set would demote every
  installed builtin to a later `conflict`.

### Marker schema

`<KERVAN_HOME>/skills/.kervan-bundled.json`:

```json
{
  "version": "<release version>",
  "skills": { "<name>": { "kind": "dir|file", "sha256": "<hex>" } }
}
```

Keys are sorted for a stable diff; a directory skill's `sha256` covers its file
tree (see `hash_dir`). `skills_install::bundled_names()` exposes the name set to
discovery, which tags those entries `source: builtin` in `kervan skills status`
(`docs/CONFIGURATION.md`).

### Consuming the marker in the prompt (#372)

`startup.rs` no longer hard-codes companion-skill names in the team rubric.
`build_skill_prompts` collects the resolved skill names from the same gated
discovery the `# Loaded Skills` catalog uses, and `build_team_guidance_prompt`
renders the `Domain Skills & Modular Guidelines` bullet from
`DOMAIN_SKILL_HINTS` filtered by that list. Nothing resolved → no bullet at
all (no dangling `Skill(skill: "...")` references, which is what a
skill-less Windows install used to emit).

Previous: [Tool-Output Redaction & Operational Logging](redaction-and-logging.md) | [Index](./README.md) | Next: [Runtime Observability](runtime-observability.md)
