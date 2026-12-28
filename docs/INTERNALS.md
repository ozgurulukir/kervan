# Internals (moved)

[Home](./README.md) > **Internals (moved)**

The engine internals documentation was reorganized into the [Internals](internals/README.md) namespace. Old links and `#anchor` bookmarks should start there.

## Where to go now

- [Kervan Internals: How the Engine Works](internals/workspace.md) — Rust workspace and web gateway layout.
- [Memory Mechanism](internals/memory.md) — long-term, episodic, and session memory.
- [Context Mechanism](internals/context.md) — token counting, compaction, and resume.
- [Evolution Mechanism](internals/evolution.md) — evolution file layout, thresholds, and lifecycle.
- [System Prompt Construction](internals/system-prompt.md) — how the system prompt is assembled.
- [Model Fallback Mechanism](internals/model-fallback.md) — fallback chain and error recovery.
- [MCP Client](internals/mcp-client.md) — stdio, SSE, and HTTP MCP boot flow.
- [Data Flow Summary](internals/data-flow.md) — end-to-end data flow diagrams.
- [Tool-Use Pairing & Event Delivery](internals/tool-result-hygiene.md) — tool/result pairing and terminal hand-off.
- [Tool Execution Pipeline](internals/tool-execution.md) — resolution performance, upload hardening, SSRF guard.
- [Team Artifact Deliverables](internals/team-artifacts.md) — artifact persistence pipeline.
- [Unified Catalog & Provenance Indexer](internals/catalog.md) — URNs, naming, storage, and freshness.
- [Catalog Ecosystem & DAG Scheduler](internals/catalog-ecosystem.md) — lifecycle tooling, causality, and worktrees.
- [Dynamic Configuration Hot-Reload](internals/config-hot-reload.md) — runtime mutation engine.
- [TypeScript Unified Config SDK](internals/ts-config-sdk.md) — `kervan-ipc/config` and gateway consolidation.
- [Hierarchical Configuration Scoping](internals/config-scoping.md) — scopes and launch flags.
- [Node Identity & Secure Mesh Transport](internals/mesh-transport.md) — Ed25519 identity and Noise XX transport.
- [Fleet Event Feed & Mesh Hardening](internals/mesh-fleet-surfaces.md) — event feed, mailbox, telemetry, fixture loop.
- [Workspace Trust Gate & Platform Abstraction](internals/trust-gate.md) — trust enforcement and platform layer.
- [Tool-Output Redaction & Operational Logging](internals/redaction-and-logging.md) — secret scrubbing and structured logs.
- [Bundled-Skill Installer](internals/bundled-skill-installer.md) — installer algorithm and marker schema.
- [Runtime Observability](internals/runtime-observability.md) — `sessionsList`, health, and crash artifacts.
- [Session-Registry Retention](internals/session-registry-retention.md) — archival, compaction persistence, transcript bounds.
- [File-Length Ratchet](internals/file-length-ratchet.md) — the `scripts/check-file-length.mjs` policy.
- [Fixture Schedule & Template Confinement](internals/fixture-schedule.md) — fixture scheduling rules.
- [Desktop Shell Bridge](internals/desktop-shell-bridge.md) — `kervan-desktop` IPC bridge.

## Security: POSIX / PowerShell destructive-command split

`engine/security.rs::check_dangerous_command()` is the single entry point called by
`BashTool`, but the destructive-command rule set is split by shell flavour:

- **Parse gate and AST rules** — `kervan-core/src/engine/security/parse.rs`
  and `ast_rules.rs`. `check_command_at_depth` first runs the AST pass on the
  heredoc-stripped line: `tree-sitter-bash` parses the command, a
  `root_node().has_error()` tree fails closed to the text checker, and
  `word_only_pipelines` extracts static argv only for command sequences joined
  by `&& || ; |` whose every named node is in the word-only allowlist and whose
  words contain no globs, brace/parameter expansion, tilde expansion, or
  escapes. `PipedIntoInterpreter` is the first rule ported onto the tree, with
  its text twin still active as a second pass; `tests/census_tests.rs` (generated
  by `scripts/generate-shell-verdict-census.mjs` from the pre-change tree) pins
  127 expected verdicts so no previously refused command becomes auto-approved.
- **POSIX rules** — `kervan-core/src/engine/security.rs` (`BLOCKED_COMMANDS`,
  `check_rm`, `check_dd`, `check_redirects`, `check_chmod`, `command_payloads`).
  They always run, for every command line, after the AST pass.
  `check_command_at_depth` strips terminated heredoc bodies before splitting
  (via `shell_usage::strip_heredocs_for_security`), leaving redirects and
  commands outside the body intact and keeping unterminated heredocs intact so
  checks fail closed; interpreter-fed bodies and unquoted-body expansions are
  not analysed.
- **PowerShell rules** — `kervan-core/src/engine/security/powershell.rs`
  (`powershell::check`), dispatched from a single hook in `check_command_at_depth`.
  They apply when `cfg!(windows)` (the native shell is PowerShell) or when the
  command line contains an explicit `pwsh`/`powershell` invocation on any
  platform; `-Command`/`-c` payloads are re-checked through the same rule set.
  Behind the same shared parse gate, `powershell::ast` extracts argv from
  word-only `tree-sitter-powershell` command sequences (command-name and
  parameter nodes) and the cmdlet rules run on those node facts first, with
  the text rules as second pass. Here-string bodies are string literals:
  `powershell::here_string::strip` replaces terminated `@'…'@` / `@"…"@`
  spans with an empty literal before splitting (re-emitting `$(…)` bodies
  of expandable here-strings, which do execute; the scan is quote-aware
  and nested subexpressions are checked recursively), so a body containing
  `Remove-Item -Recurse -Force C:\` is allowed while the same text as a
  real command is refused; comments are dropped first so a fake opener in
  a `#` comment cannot hide the command after it, and unterminated
  here-strings stay intact.

PowerShell matching resolves the cmdlet through the `Remove-Item` alias set
(`rm`, `ri`, `rd`, `rmdir`, `del`, `erase`), ignores case, and uses a
PowerShell-aware tokenizer so Windows drive roots (`C:\`), `$HOME`,
`$env:SystemRoot`, `C:\Users*`, registry hives, disk/volume cmdlets, `diskpart`,
`cmd /c rd /s /q` / `del /f /s /q`, power cmdlets, and destructive `bcdedit`
subcommands are blocked without refusing benign build/temp cleanup. WSL and
bash-on-Windows continue through the POSIX table.

## Memory maintenance cadences

The maintenance section of [Memory Mechanism](internals/memory.md)
describes both the decay/archive cadence and the default daily deterministic
consolidation cadence (`memory.consolidation_interval_hours`, default 24; `0`
disables), including the report-only near-duplicate similarity rule (Jaccard >= 0.9;
no merging on similarity alone in stage 1). Stage 2 (`memory.proposals`, default
`true`) generates idle-time model proposals for those clusters (`proposals.rs`,
`memory_proposals.jsonl`) and applies them only
after explicit operator approval via `memoryProposalsApprove`; rejection and
staleness are terminal, with every decision recorded in `memory_audit.jsonl`.

## Hermetic memory behavioral eval suite

`kervan-core/src/engine/memory/eval_tests.rs` pins end-to-end long-term memory
behavior over tempdir stores (no daemon, network, or real `~/.kervan`):
top-5 retrieval precision across categories, merged global+project vs
global-only prompt fragments (#1367), temporal supersede visibility across
fragment/search/listing plus archive history (#1361/#1362), `write_policy`
assist vs manual and deliverable re-processing idempotency, and abstention plus
fragment budget/truncation with zero writes while prompt recall boost is off
(#1363). Run it with
`cargo test -p kervan-core --lib engine::memory::eval_tests -- --nocapture`;
each scenario emits greppable `eval <key>=<value>` scorecard lines
(`precision_at_5`, `active_versions`, `fragment_char_len`, …). Any issue that
flips a memory default (`memory.temporal_enabled`, `memory.write_policy`) must
cite this suite's before/after numbers in its PR description.
