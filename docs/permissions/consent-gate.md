# Cross-Node Consent Gate

[Home](../../README.md) > [permissions](./README.md) > **Cross-Node Consent Gate**

## 10. Cross-Node Consent Gate — Mesh Inbound Executions

**Files**: `kervan-core/src/permissions/distributed_gate.rs`, `kervan-core/src/mesh/router.rs`

The local `PermissionManager` covers tools executed by the daemon's own
sessions. Tools executed **on behalf of a remote peer** (mesh Stream 0x05
meta-tool calls) cross a node boundary and get their own approval gate:
`DistributedConsentGate`, installed on the stream router at daemon startup.

### Policy

- **Read-only** inbound tools run without prompting unless their own
  `Tool::check_permissions` returns `Ask`, which elevates them into the gate.
- **Mutating or destructive** inbound tools (everything else, classified per
  registered tool via `MeshWorker::consent_risk`) suspend and raise an
  operator consent request. Fails closed: rejection or the **120 s** ceiling
  denies the call; no gate installed also refuses elevated calls.
- Before the gate, `MeshWorker::execute_request` applies the same tool-level
  pre-dispatch checks as the local executor: `is_enabled`, `validate_input`,
  and `Tool::check_permissions`. A tool's `Deny` is a hard refusal (typed
  `ToolError::Refused`, signed as `"kind": "refused"` for caller health
  accounting) that operator consent cannot override; `updated_input`
  substitutions are re-validated and re-sanitized before `call`. An `Ask`
  without substitution is decided by the router's consent check below, which
  also elevates read-only tools whose `check_permissions` asks.
- The originating identity is **authenticated**, not wire-claimed: the inbound
  router derives `ToolContext.caller_node_urn` from the Noise-authenticated
  peer's pinned registry record and refuses any request whose wire
  `caller_node_urn` disagrees with that record (attested refusal, fail-closed).
  Team dispatch and remote proxies stamp the dispatching node's own URN, so a
  nested `remote_proxy` call cannot present itself as `urn:kervan:node:local`
  and ride the operator's local `AllowSession` grants.
- The sanctioned `subagent_task` dispatch channel is **exempt** from the
  interactive gate: it already carries its own guard stack (Director-tier
  floor, tenant boundary, worktree containment, prompt sanitization, headless
  fail-closed permissions), and interactive gating would strand unattended
  cross-host team runs. Its `check_permissions` is still consulted, so a
  future `Deny` override on that tool is enforced. The originating workspace
  trust scope rides the `subagent_task` payload (`unchecked` / `read-only` /
  `full`), is validated against the pinned peer's authenticated tier and
  project authorization, and is stamped onto the worker bridge kit — a
  missing claim clamps to `read-only`, a malformed claim is refused (#1394).

### Operator surface

Pending consent requests are listed in `meshStatus` as `pending_tool_consents`
(request id, originating peer, tool, summary, risk tier) and decided with the
existing `meshApproveConsent` / `meshRejectConsent` RPCs — a tool-consent
request is matched by exact request id or by an unambiguous node identifier
(ambiguous matches are refused with the candidate ids, per the #412
discipline). Note the identifier precedence: an identifier that matches both a
pending tool consent and a pairing candidate resolves the tool consent first —
re-run the command for the pairing. Pending consents are capped per
originating peer, and the elevated-request wait runs outside the inbound
execution concurrency budget, so an unanswered consent cannot pin an execution
slot.

The shipped operator surface approves **once** (`AllowOnce`). The gate also
supports session-scoped approval (`AllowSession`, cached per
`(originating_node_id, executing_node_id, tool_name)`), which the interactive
path does not expose yet. Cached grants expire 15 minutes after approval
(`DEFAULT_SESSION_ALLOWLIST_TTL`) and are revoked when the originating peer
disconnects, so a long-lived daemon never carries stale session approvals
(#1396).

Previous: [Configuration: Permissions & Teams](configuration-teams.md) | [Index](./README.md) | Next: [Gateway Prompt Behavior](gateway-prompts.md)
