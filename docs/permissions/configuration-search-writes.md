# Configuration: Search & Write Directories

[Home](../../README.md) > [permissions](./README.md) > **Configuration: Search & Write Directories**

## 9. Configuration

### Glob/Grep out-of-cwd searches (`additional_search_dirs`)

The Glob and Grep tools can only read inside the project cwd **plus** the
directories in `permissions.additional_search_dirs` (and the default
`~/.kervan`, mirroring the file tools). A search targeting any other
directory triggers an interactive permission prompt showing the requested
path; the user can **allow** it for that single call, or **always allow**,
which adds the directory to `additional_search_dirs` (live immediately, and
persisted to config when `persist_grants` is on). Other channels' "always
allow" buttons map to the same directory-scoped grant — never a whole-tool
opening. Headless contexts (cron, sub-agents) have no one to ask: they get
cwd + config dirs only, and anything else fails closed as before.

### FileWrite/FileEdit out-of-cwd writes (`additional_write_dirs`)

The write twin of the search flow above. The file-write tools can only write
inside the project cwd **plus** `permissions.additional_write_dirs` (and the
default `~/.kervan` state root, **plus the OS temp dir** — `std::env::temp_dir()`
is seeded into the write boundary at startup so agent scratch writes need no
grant; `permissions.allow_temp_scratch_writes`, default `true`, gates the seed
and `false` restores the cwd + state-root boundary exactly. The seed is
startup-time: flipping the knob takes effect on the next restart, and the
always-on temp grant never covers reads). The temp root is a shared
namespace on multi-user hosts (e.g. `/tmp` on Linux is world-writable):
the tools re-validate symlink escapes at call time, but scratch-file
confidentiality follows the temp dir's own permissions, and a
check-to-open race against another local user's pre-created symlink
cannot be fully closed — set the knob `false` on shared hosts where
that matters). A write to any other path used to be
a trap: the
permission layer asked, the user allowed, and the tool's path validator then
rejected the path anyway. Now a write whose target falls outside the boundary
triggers a prompt that carries the resolved target path (the `target_path`
field on the `permission_request` event; every gateway renders it, e.g.
`Target: /tmp/x (outside project dirs)`):

- **Allow** grants that exact target for the single call (one-shot, removed
  when the call finishes).
- **Always allow** grants the target **itself** — recorded live in
  `additional_write_dirs` and persisted to config when `persist_grants` is
  on. The prompt's `target_path` names exactly what gets granted: approving
  one file never widens to its parent directory (a directory is granted
  wholesale only when the target itself is a directory). Never the whole
  tool.
- Whole-tool allow rules (`FileWrite → *`) still skip the prompt but can
  **never** extend the write boundary: without an interactive grant the
  validator rejects the path as before.
- Write grants live in a list **distinct** from `additional_search_dirs`
  (`GrantedWriteDirs`), so a read grant can never widen the write boundary,
  and the tools re-run the full validation (including the symlink-escape
  check) at call time. Headless contexts stay cwd + seeded roots only — the
  state root and the temp scratch root (#1082) are the out-of-cwd targets
  they can write without a grant.
- `NotebookEdit` is wired into the same write flow (`notebook_path` input,
  grants from `GrantedWriteDirs`).
- `FileRead` is wired into the read flow: an out-of-boundary read prompts
  like a Glob/Grep search — **Allow** grants the file for the call,
  **Always allow** grants the exact file path into `additional_search_dirs`
  (siblings keep prompting; issue #417: the grant is never widened to the
  parent directory). Known gap: in `Plan` mode FileRead matches the
  read-only name heuristic and takes the direct path, so out-of-cwd reads
  still fail silently there (pre-existing; by design of Plan-mode
  read-only auto-allow).

Previous: [Full Permission Check Flow](check-flow.md) | [Index](./README.md) | Next: [Configuration: Permissions & Teams](configuration-teams.md)
