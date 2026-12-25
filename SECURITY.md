# Security Policy

Kervan is a personal coding-agent platform: a Rust daemon and CLI (`kervan-core`)
with chat-surface gateways (Telegram, Feishu, WhatsApp, Web) built on a shared
TypeScript IPC library (`ts-ipc`). If you run it, it holds real credentials
(model API keys, chat tokens) and can execute tools on your machine — so
security reports are taken seriously.

## Supported Versions

| Version | Supported |
| ------- | --------- |
| 3.0.x   | ✅        |
| < 3.0   | ❌        |

Security fixes land on `master` and are released as patch versions of the
current minor line. There are no long-term support branches.

## Reporting a Vulnerability

**Please do not open a public issue for a security report.**

Use one of these channels instead:

1. **GitHub private vulnerability reporting** (preferred):
   <https://github.com/ozgurulukir/kervan/security/advisories/new>
2. **Email**: `ozgur.ulukir@gmail.com` (please put "Kervan security" in the
   subject line).

When reporting, please include:

- The version or commit you tested against (`kervan-core --version`, or the
  commit hash).
- A description of the issue and its suspected impact.
- Steps or a minimal reproduction (config snippets are fine — redact real
  credentials).

## Scope

In scope:

- `kervan-core` daemon: agent query loop, tool execution, permission gates,
  Unix-socket IPC router, cognitive memory store, asset catalog.
- Fleet Mesh: Ed25519 sovereign identity, Noise XX transport, LAN discovery
  and pairing, multi-stream router, distributed consent gate.
- Gateways and surfaces: Telegram, Feishu, WhatsApp, Web gateways, the
  `ts-ipc` IPC library and CLI.
- Credential handling: secret redaction on the wire, in telemetry, and in
  stored transcripts.

Out of scope:

- Vulnerabilities in third-party dependencies that have no Kervan-specific
  impact (report those upstream; dependency alerts are tracked in-repo).
- Reports from running an instance you do not own, or any testing that is
  destructive to other people's systems or data.
- The tool-use agent intentionally performing actions the operator's own
  permission configuration already allows.

## Workspace Trust Model

The workspace trust gate (`engine/trust/`, trust model version 1) answers one
question before any agent loop runs: **does the operator trust this workspace
root?** Untrusted code can hide prompt injection in a README, a skills file,
or a build script — trust is decided on the workspace, once, by a human, not
inferred per prompt.

### Registry semantics

- Entries live in the **global config** (`~/.kervan/config.json`, the sole
  authority — `trust_gate` is excluded from the project-overridable keys, so
  a repo-local config can never enable the gate or grant trust to itself).
- The registry key is the **SHA-256 of the canonical workspace root**: the
  absolute path with symlinks resolved, bound to the nearest ancestor holding
  a `.git` anchor, so any session in a subdirectory of the same repo resolves
  to the same entry. A dotfiles-as-home setup anchors a strictly nested path
  to itself — one grant must never silently cover the whole home tree.
- **No auto-trust, nothing inferred.** A workspace is admitted only on an
  explicit decision — a registry entry a human wrote, or the one-shot
  `KERVAN_TRUST_WORKSPACE=1` daemon grant — never derived from the cwd, a git
  anchor, a previous session, or the directory simply being there. Presence
  is the one signal that must never stand in for consent: a clone, a
  submodule, a downloaded tarball, a CI checkout and a generated scratch tree
  all arrive holding instruction files, skills, build scripts and env files
  the operator did not write, and the first turn follows that content before
  anyone has read it.
- **Fresh installs fail closed; existing configs stay untouched (#890).**
  When no `~/.kervan/config.json` exists yet, initial creation (`kervan-core`
  config creation and `kervan init`) seeds `trust_gate.enabled: true`. Existing
  installs whose config omits `trust_gate` or sets `enabled: false` stay in
  **shadow mode** across upgrades (every gate point still runs and an untrusted
  workspace emits a `workspace.untrusted` audit record on the fleet event feed,
  but nothing is refused). A non-enforcing config is still never silent:
  `projectsList` reports the effective `trust_scope` per row, `kervan doctor`
  reports the `Trust Gate` state, and the sidebar shows one neutral `Trust gate
off — every workspace runs without a trust check.` note, while `none` — gate
  on, entry required and missing — stays a per-row warning, and create/switch
  will be refused (#887, #891).
- **Shadow mode governs admission, not reading.** Whether the gate is on or
  off, the workspace's `AGENTS.md`, `.kervan/KERVAN.md`, `.kervan/skills/`
  and build scripts are loaded and followed from whichever directory the
  session starts in. Shadow mode therefore suits a tree whose content you
  have already reviewed; before running in a checkout you have not read,
  enable the gate and pin an entry.
- An entry can record the workspace's git remote (userinfo stripped before
  persistence) so a moved or re-pointed repo no longer silently passes;
  equality of the recorded remote is compared, the URL is never surfaced.

### Where the gate applies

There is no headless mode of the gate. One gate answers for every way a
workspace is used; headlessness changes only the shape of a refusal, because
a process with no TTY has nobody to ask.

| Gate point                                          | Workspace it decides                                                  | When it refuses (gate enabled)                                                                             |
| --------------------------------------------------- | --------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| Daemon startup, before the socket binds             | the daemon's own workspace (`--cwd`)                                  | interactive: the trust card, whose default and Enter both exit; non-interactive: `exit 1` with remediation |
| Every IPC `initialize`                              | the workspace a session is bound to — CLI, web and every chat gateway | structured `workspace_untrusted` deny; a daemon has no TTY, so it never prompts                            |
| Project switch, `/projects new`, team spawn and run | the target workspace of that one operation                            | structured deny, and nothing durable is written before it passes (#867)                                    |

A team is re-gated at run time, so a pass recorded at spawn cannot be reused
to execute it later.

The daemon-internal `home` session is exempt at the per-connection point: its
cwd is substituted by the daemon, so no client path reaches the gate
unevaluated through it.

Known gap, stated rather than implied: a **remote** mesh sub-agent task is
governed by the tenant boundary (`RemoteNodeCapability::allows_project` plus
worktree containment), not by this gate, so a `read-only` scope is not yet
enforced on work dispatched to a peer node. Mechanics are in
[Workspace Trust Gate](docs/internals/trust-gate.md) (§14).

### Scopes

| Scope       | Session tools                                                                                                   | Team toolbelt                               | Per-connection gate |
| ----------- | --------------------------------------------------------------------------------------------------------------- | ------------------------------------------- | ------------------- |
| `full`      | all tools                                                                                                       | full                                        | admitted            |
| `read-only` | read-only tools only — every tool whose `is_read_only()` is false is denied at permission resolution, no prompt | sub-agents inherit the same read-only stamp | admitted            |

Both scopes admit the session; the scope seeds the session's permission
bridge at creation, stamps team sub-agents through a cloned bridge (a team
never leaks a scope across teams), and re-gates each spawn/run.

### Guarantees

- **Headless fail-closed**: with the gate enabled, a non-interactive startup
  and every per-connection gate (initialize, project switch, team spawn and
  run) refuse an untrusted workspace with a structured, machine-readable
  deny — never a prompt a cron job cannot answer.
- **Interactive card, safe default Exit**: the foreground daemon startup in
  an untrusted workspace shows a trust card whose Enter/EOF/unknown input
  all **exit** instead of granting. The web trust card's unknown/absent
  choice is **deny**.
- **Global-config-only**: the registry and the `enabled` flag are global
  config; repo-local config cannot self-grant.
- **Recoverable in place, without weakening the gate**: the
  workspace-independent commands (`kervan trust add|list|revoke`,
  `kervan config reload`, `kervan doctor`, `kervan --version`) open no
  session, and the daemon serves `config.reload` before the IPC handshake
  (`kervan-core/src/recovery.rs`), so a moved or untrusted workspace can be
  recovered without a daemon restart. Nothing workspace-scoped is exempt: a
  session, `-p` prompt, project switch or `kervan skills status` in that same
  workspace still fails closed.
- **Env one-shot never persists**: `KERVAN_TRUST_WORKSPACE=1` grants `full`
  for that single daemon process at startup; it is read at exactly one site,
  never written to config, and never applied to client-supplied cwds.
- **No inline approval on messaging surfaces**: Telegram, WhatsApp and Feishu
  rethrow the structured deny and exit with host-side remediation — no
  one-tap grant in a chat, because reflexive taps are exactly the failure
  mode the gate exists to prevent.
- **Audit trail**: grants, revocations, prompts, refusals and shadow-mode
  sightings emit structured records (`trust.granted`, `trust.revoked`,
  `trust.prompted`, `trust.blocked`, `workspace.untrusted`) on the fleet
  event feed, each keyed by the workspace's SHA-256.

### Operations

```bash
kervan trust list                        # inspect the registry
kervan trust add /srv/repo               # CLI default scope: full
kervan trust add /srv/repo --scope read-only # least privilege, explicit
kervan trust revoke /srv/repo            # drop an entry (by path or sha256)
KERVAN_TRUST_WORKSPACE=1 kervan-core     # one-shot, never persisted
```

After CLI edits, `kervan config reload` makes a running daemon see the new
registry — no restart needed; IPC/Web grants refresh the live view without a
reload. `kervan trust add|list|revoke`, `kervan config reload`,
`kervan doctor` and `kervan --version` are workspace-independent and stay
reachable in an untrusted or moved workspace, which is exactly what makes a
move recoverable; `KERVAN_TRUST_WORKSPACE=1` is a daemon-startup one-shot
only and has no effect on CLI invocations. Mechanics, gate points, and the structured deny envelope
are documented in [Workspace Trust Gate](docs/internals/trust-gate.md) (§14); the
`trust_gate.*` config keys are in the [Configuration Reference](docs/configuration/README.md);
enabling the gate on an existing fleet is a runbook procedure in
[Enabling the Trust Gate](docs/operations/trust-gate-and-dependabot.md).

## Expectations

This is a personal project maintained in spare time. Reports are read and
triaged as quickly as possible, but there is **no SLA and no bug bounty**.
Credit is gladly given in the fix commit or advisory if you want it.

The repository's recorded security-audit dispositions (what was found, fixed,
or accepted as risk) are documented in
[`docs/operations/security-findings.md`](docs/operations/security-findings.md).
