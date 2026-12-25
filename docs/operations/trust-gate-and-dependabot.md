# Enabling the Trust Gate & Dependabot

[Home](../../README.md) > [operations](./README.md) > **Enabling the Trust Gate & Dependabot**

## Enabling the Trust Gate

Fresh installs seed `trust_gate.enabled=true` when `config.json` is first
created (#890). Existing installs whose config omits `trust_gate` or sets
`enabled: false` stay in **shadow mode** (`trust_gate.enabled=false`):
nothing blocks, and every untrusted workspace the daemon sees only leaves a
`workspace.untrusted` audit record on the fleet event feed. This procedure
turns enforcement on for an existing fleet (the trust model itself is
documented in [`SECURITY.md`](../../SECURITY.md); mechanics in
[INTERNALS.md](../internals/README.md) §14).

**(a) Observe in shadow.** Run the current fleet in shadow mode for a while
and review what the gate saw: open the web gateway's Fleet activity panel —
`workspace.untrusted` rows carry a ⚠️ badge with the canonical path in the
tooltip — or read the feed directly:

```bash
grep workspace.untrusted ~/.kervan/events/live.jsonl
```

Every path listed here is a workspace that enforcement would refuse; make
sure each one you expect is the real workspace root (the canonical
git-toplevel), not a moved or re-pointed checkout.

**(b) Pre-seed the registry.** Grant trust to the workspaces you verified.
The one-shot CLI defaults to **`full`**; pass `--scope read-only` explicitly
for least privilege (the IPC and web-card grant path defaults to
`read-only` instead):

```bash
kervan trust list
kervan trust add /srv/repo --scope full
kervan trust add /srv/tools --scope read-only
```

**(c) Enable enforcement.** Set the flag in the **global** config (repo-local
config cannot carry it — `trust_gate` is global-config-only):

```json
{ "trust_gate": { "enabled": true } }
```

then make the running daemon pick it up: `kervan config reload` (it issues
the `config.reload` IPC without opening a session, so it also works from an
untrusted or moved workspace), `/config reload` inside an interactive
`kervan` session, or a daemon restart. Registry entries added via the CLI
also need this reload — unlike web-card/IPC grants, which refresh the
daemon's live view instantly.

**(d) Verify enforcement.** From an untrusted cwd, a new session must fail
closed instead of opening:

```bash
cd /tmp/not-trusted && kervan          # one-shot CLI refuses the workspace
cd /tmp/not-trusted && kervan config reload   # still works: opens no session
```

Expect the structured deny (`code: workspace_untrusted`) with the canonical
path and remediation; the daemon keeps serving already-trusted workspaces.
A foreground restart in an untrusted workspace shows the interactive trust
card whose safe default is **Exit** — Enter/EOF/unknown all exit.

**(e) Rollback.** Flip the flag off and reload (`/config reload` or daemon
restart) — enforcement stops immediately; the registry is untouched:

```json
{ "trust_gate": { "enabled": false } }
```

A refused gateway or tab recovers on its next reconnect; revoked/renamed
entries can be dropped with `kervan trust revoke <path|sha256>`.

## Dependency Automation (Dependabot)

Three layers run on the repository (`.github/dependabot.yml` + repo settings):

- **Alerts** — always on; vulnerable dependencies surface in the Security tab.
- **Security updates** — enabled in repo settings; Dependabot opens auto-PRs
  for alerts whenever a patched version is reachable from the declared
  requirements.
- **Version updates** — weekly; minor+patch grouped into one PR per ecosystem
  (`cargo` @ `kervan-core`, `npm` @ root workspace, `github-actions`), major
  bumps stay individual for deliberate review.

Alert triage flow: bump the dependency if a patched version is reachable;
remove or replace the dependency when its parent pins it below the patch
(#238 replaced the blocked `docx-rs` chain with the internal `docx_extract`).
Accepted risks (dev-scope, no upstream path — e.g. `minimatch` < 11) are
recorded in the sweep history and re-checked each round.

Rust-side bumps require rebuild + daemon/gateway restart after merge (see
Daemon Restart); npm-side bumps ship via `./install.sh`.

## See also

- [Release process](release-policy.md)
- [Usage guide](../usage/README.md)

Previous: [Authorization & Diagnostics](runbook-diagnostics.md) | [Index](./README.md) | Next: [Release Guide](release-policy.md)
