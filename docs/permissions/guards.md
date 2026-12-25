# Built-in Guards

[Home](../../README.md) > [permissions](./README.md) > **Built-in Guards**

## 6. Built-in Guards — Live Path Deny, Command, and Fetch Checks

There is exactly **one** permission engine: `PermissionManager` (section 3),
reached from `execute_tool_with_permission` (section 5). An earlier second
engine under `engine/permission_gate/` was never constructed and was deleted in
#636; a rule added there could not have had any effect, so its advertised
auto-denies were never a guarantee. What actually protects the credentials is a
small set of hardcoded guards, each on the live path:

| Guard                                        | Where it runs                                                        | Overridable? |
| -------------------------------------------- | -------------------------------------------------------------------- | ------------ |
| Write-path deny (`.env`, `.git`, `.ssh`)     | `permissions/path_deny.rs`, evaluated as step 0 of the manager       | No           |
| State-root `AGENTS.md`/`config.json` (#1097) | `permissions/path_deny.rs` anchored predicate, step 0 of the manager | No           |
| Dangerous-command blocking                   | `engine/security.rs` `check_dangerous_command()`, from `BashTool`    | No           |
| Outbound fetch SSRF guard                    | `net_guard.rs`, on every `WebFetch`/template/image download          | No           |
| Interactive prompt + timeout                 | `permissions/gate.rs` `PermissionGate`, from the executor ask branch | —            |

### 6.1 Write-path deny — `.env`, `.git`, `.ssh`

**File**: `kervan-core/src/permissions/path_deny.rs`

`FileWrite`, `FileEdit` and `NotebookEditTool` carry a target path in their
input (`file_path` / `notebook_path`). `denied_write_target()` inspects that
path **lexically** — split into components on `/` and `\`, `.` dropped and
`..` applied — and then **canonically**: the existing prefix is resolved
through symlinks (ancestors for a not-yet-created tail) and the canonical
target is re-checked, so a symlink inside a granted prefix cannot smuggle
a write into a protected location. It denies writes to:

| Protected target                               | Rule                                                                                                                                                 |
| ---------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `.env` credential files                        | file name ends in `.env` (`prod.env`), or is `.env`/`.env.<variant>`                                                                                 |
| `.envrc` and credential backups                | `.envrc` (any prefix), and credential files under a backup suffix (`.bak`, `.backup`, `.old`, `.orig`, `.save`, `~` — `prod.env.bak`, `.env.local~`) |
| Trailing dot/space spellings                   | trailing `.`/` ` stripped per component (Windows ignores them): `.env.`, `.git `, `.ssh.` deny like their clean spellings                            |
| `.env` placeholder templates                   | **allowed** for `.env.example`, `.env.sample`, `.env.template`, `.env.dist` (backups of templates stay allowed too)                                  |
| the `.git` directory (metadata, hooks)         | any path component is exactly `.git`                                                                                                                 |
| the `.ssh` directory (keys, `authorized_keys`) | any path component is exactly `.ssh`                                                                                                                 |

The verdict is **Deny**, not Ask, and it is evaluated as step 0 of
`check_permission_with_read_only` — before the configured deny rules, the
headless toolbelt overlay, the allow rules, the ask rules and the
`BypassPermissions` short-circuit. Nothing widens it: not an all-inputs
"Always allow" rule, not a headless team bridge, not bypass mode. A denial is
an ordinary tool error whose message names the path, why it is protected, and
what to do instead (write a template, or have the operator edit the file).

Deliberate consequences:

- `.git/hooks/*` writes are refused as well. Installing a hook is an operator
  action (or `git config core.hooksPath`), not an agent deliverable.
- A **symlink** pointing into a protected directory is caught on the
  canonical target (existing ancestors resolved, a non-existent tail
  rejoined verbatim), and the tools' own `resolve_and_validate_path`
  re-checks the same deny when a covering grant would otherwise admit a
  symlinked spelling by rewriting it to its canonical target. The deny
  is an additional floor, not the whole boundary: a relative spelling is
  canonicalized against the daemon process directory, so the tool-level
  resolution (which knows the session cwd) remains the guard there.
- Shell writes are out of scope: `Shell` (aliases `Bash`/`sh`/`pwsh`) takes a command, not a path, so
  `echo x > .env` is not path-inspected. `check_dangerous_command()` (section
  7.1) is the shell-level gate, and it does not enumerate these files.
  The sandbox narrows this gap for the state root: a sandboxed shell no
  longer receives the whole state root read-write (only the working
  directory RW and the state `skills` dir RO, with the backend's own
  tmp), so `config.json` and the mesh identity are not shell-writable
  through the sandbox. Credential files inside the working directory
  remain shell-writable — that residual is documented, not solved.
- Unknown tools (MCP bridges, remote proxies) declare no path field, so the
  predicate cannot inspect them. Remote execution of a write on a peer node
  also bypasses the local manager entirely (that is the consent-gate gap
  tracked in #636, not a rule gap).

#### State-root instruction/config files (#1097) — decision

`~/.kervan/AGENTS.md` (the user-level global instruction layer, #1095) loads
unconditionally into every session, and the state root sits inside the seeded
`GrantedWriteDirs` boundary — so an agent that can write the state root can
persist instructions across all future projects (and rewriting `config.json`
is strictly worse: it rewrites permissions themselves).

**Decision: deny agent writes to exactly those two files, anchored at the
resolved state root, evaluated at step 0 beside the built-in path deny.**
`PermissionManager` carries a runtime-only `state_root_protected` root armed
by daemon startup (`brand_home::home_opt()`); headless children derived via
`headless_toolbelt_child` inherit it. The predicate
(`path_deny::is_protected_state_root_file`) compares lexical components
(`.`/`..` resolved textually, case-insensitive, trailing dot/space
stripped) against `<root>/AGENTS.md` and `<root>/config.json` only, and
then re-checks the canonical target against the canonical root, so a
symlink inside a granted prefix pointing at either file is denied too.

Alternatives considered and rejected:

- **Extending the purely lexical deny by basename** (deny every
  `AGENTS.md`/`config.json`): a project `AGENTS.md` is a legitimate,
  everyday deliverable; banning it everywhere would break normal work to
  protect one directory. The anchor (the resolved root) is the one
  rooted input the predicate needs; the canonical arm resolves symlinks
  against the live filesystem for the target spelling.
- **Carving the files (or the whole root) out of the seeded write
  boundary**: the boundary is directory-granular (`GrantedWriteDirs`
  holds directories), the state root legitimately receives agent writes
  (sessions, memory, scratch), and interactive grants confer whole
  directories — a carve-out would either deny too much or reopen on the
  first grant. The files stay inside the boundary; the step-0 deny is
  the protection, and it cannot be widened by rules, grants, headless
  overlays, or `BypassPermissions`.

Legitimate-workflow cost, stated plainly: an operator who wants an agent
to edit their own `~/.kervan/AGENTS.md` or `config.json` must do it
directly (or ask the agent to write the content to a project file and
copy it over). The denial message says exactly that and points at the
project's own `AGENTS.md` for project-scoped instructions. Shell writes
remain out of scope for the same reason as §6.1 (`check_dangerous_command`
is the shell gate); the sandbox no longer mounts the state root RW (see
§6.1), and a symlink inside the boundary pointing at the protected files
is denied on its canonical target at step 0 as well as re-checked by the
write tools' `resolve_and_validate_path` grant rewrite.

### 6.2 Dangerous commands, SSRF, and the prompt flow

- **Dangerous commands** — `engine/security.rs::check_dangerous_command()` is
  called by `BashTool` on every invocation and hard-blocks the blocklist in
  section 7.1 before any permission decision.
- **SSRF** — `net_guard.rs` validates every outbound fetch (section 7.2).
- **Interactive prompt** — an `Ask` verdict becomes
  `EngineEvent::PermissionRequest`; the executor registers a
  `PermissionGate` request keyed by `(session_id, tool_use_id)` and waits up to
  `permissions.ask_timeout_secs` for `permissionResponse`, denying on timeout
  or channel close (section 4). A headless bridge fails an uncovered `Ask`
  closed immediately instead of waiting.

---

Previous: [ToolExecutor — Execution Pipeline](executor.md) | [Index](./README.md) | Next: [Security Module](security-module.md)
