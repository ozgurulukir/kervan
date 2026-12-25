# Fixture Schedule & Template Confinement

[Home](../../README.md) > [internals](./README.md) > **Fixture Schedule & Template Confinement**

## Fixture schedule and template confinement (issue #1186)

`FixtureEngine::fire` persists `last_run` only when the dispatch outcome reports `ok: true`: gate declines, `ok: false` outcomes and caught dispatcher panics still emit their fixture events, but do not consume a schedule slot. Evolution rating rewrites go through `fs_atomic::write_atomic`, so a crash cannot truncate the trajectory store. `file:` templates are confined by canonicalizing both the fixture base and the target and re-checking containment, so an in-tree symlink cannot read outside the fixture directory.

Previous: [File-Length Ratchet](file-length-ratchet.md) | [Index](./README.md) | Next: [Desktop Shell Bridge](desktop-shell-bridge.md)
