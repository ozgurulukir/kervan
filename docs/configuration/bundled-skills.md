# Bundled Skills

[Home](../../README.md) > [configuration](./README.md) > **Bundled Skills**

## Bundled skills: installer-managed vs user-authored (#372)

`<KERVAN_HOME>/skills` (default `~/.kervan/skills`) mixes two ownership
classes, and the marker file is what tells them apart.

### The marker

`<KERVAN_HOME>/skills/.kervan-bundled.json`:

```json
{
  "version": "2026.11.3",
  "skills": {
    "catalog-lineage": { "kind": "dir", "sha256": "..." },
    "image-generation.md": { "kind": "file", "sha256": "..." }
  }
}
```

- written by `kervan-core skills install --bundled --source <dir>`
  (the command `install.sh` and `deploy/windows/install.ps1` call),
- `version` is the release that installed the set, `sha256` is the content
  hash the installer wrote (directory skills hash their file tree),
- a **missing or corrupt marker means "everything is user-owned"** — the
  installer then refuses to overwrite any existing entry. The failure mode is
  always "keep the operator's files", never "clobber them".
- a source tree that yields **zero** skills is refused outright (non-zero exit,
  marker untouched). A packaging bug must never rewrite the marker with an empty
  set, because that demotes every installed builtin to a permanent `conflict`;
- the run is serialized by `<KERVAN_HOME>/skills/.kervan-bundled.lock` and each
  skill is staged (`<name>.kervan-stage-<pid>`) and renamed into place, so a
  crash or two concurrent installers can never leave a half-written or mixed
  skill tree (a leftover stage/`<name>.old-<pid>` is cleaned by the next run).

### Provenance in `kervan skills status`

Entries named in the marker report `source: builtin` (installer-managed);
everything else keeps `source: user` (or `project`/`plugin:<name>` from the
other scan roots). The scan-root precedence is project `.kervan` > project
`.agents` > brand home `<KERVAN_HOME|~/.kervan>/skills` > legacy
`~/.kervan/skills` > `~/.agents/skills`, so a project copy still shadows the
bundled one.

### Upgrading / overriding safely

| Situation                                            | What the installer does                                                             |
| ---------------------------------------------------- | ----------------------------------------------------------------------------------- |
| skill absent                                         | installs it                                                                         |
| on-disk hash matches the marker (unmodified)         | no write ("already-current")                                                        |
| on-disk hash differs from the marker (you edited it) | **skips** it and copies your version to `skills/.bundled-backup/<timestamp>/<name>` |
| entry not in the marker (user-authored)              | leaves it untouched, reports `conflict`                                             |

`--force` / `--force-bundled` overwrites regardless (backing up first):

```bash
kervan-core skills install --bundled --source <repo>/.kervan/skills --force
```

Safe override recipe: author your edits as a project-scope skill in
`<repo>/.kervan/skills/<name>` (higher precedence) instead of editing the
bundled copy — reinstalls then never touch your version.

Previous: [Dynamic Configuration Hot-Reload](hot-reload.md) | [Index](./README.md) | Next: [Kervan Permission System](../permissions/overview.md)
