# Changelog

All notable changes to Kervan are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning is calendar-based (CalVer, `YYYY.MM.MICRO`) since 2026.11.0;
earlier releases used Semantic Versioning (the 2026.10.13 entry was
calendar-dated, and the 3.0.0 rebrand returned to semver with its major bump
encoding the break).

## [Unreleased]

## [2026.11.5] — 2026-11-16

### Added

- feat(cli): `kervan skills <status|install>` passthrough — the CLI spawns `kervan-core skills` with argv forwarded and the exit code propagated, instead of falling through to prompt mode and billing a model call for what looked like a subcommand (closes #386)
- feat(cli): `ts-ipc/cli/oneShotCommands.ts` is the single source of truth for the one-shot subcommand list; `printHelp()` and the dispatch order both render from it, and a parity test pins it against the chain (closes #390)
- docs(internals): §16 documents tool-output redaction as it actually behaves — pattern spans unioned with an overlapping keyword scan, `=` continuing a value while `:` deliberately does not, nesting resolved in one pass, `MAX_REDACTION_PASSES` as a defensive bound only (closes #390)
- docs(usage): "One-shot subcommands (no REPL)" section listing every client-side command and what each does with `--help` (closes #390)

### Changed

- fix(security): `redact_secrets` scans the keyword rule **overlapping** at every plausible start instead of with `find_iter`, so nested and quoted pairs (`api_key: api_key: SECRET`, spaced and quoted variants) are fully masked and nesting resolves in a single pass rather than leaking behind a fixed pass budget (closes #388)
- fix(skills): the bundled installer validates one `ns::name` prefix and normalises `::` to `-` before comparing directories, so the eight `stitch::*` skills install without a spurious conflict warning (closes #384)
- fix(cli): `kervan <subcommand> --help` answers with **that** subcommand's help and exits 0 — the generic `-h/--help` catch-all now runs after the one-shot chain, so `skills`, `evolution`, `health`, `doctor` and `config` are no longer swallowed by the top-level help (closes #390)
- fix(cli): help no longer advertises `completion <shell>`, which has no TS or Rust dispatch; resolving the remaining `globalCommands.ts` entry is tracked in #392 (closes #390)

### Fixed

- fix(skills): `sweep_residue` only removes a `<stem>.old-<pid>` / `<stem>.kervan-stage-<pid>` remnant when its stem is a managed name (shipped this release or recorded in the marker), and logs every removal — an operator skill whose name merely looks like crash residue can no longer be deleted by an install (closes #390)
- fix(skills): `install_bundled` takes the skills lock **before** reading the marker; the reverse order let a stale marker drive the wrong install decision and break concurrent-install convergence (closes #390)

## [2026.11.4] — 2026-11-15

### Added

- feat(evolution): attribute every recorded trajectory to the agent, team, session and background task that produced it — `Trajectory` gains `schema_version`, `agent_label`, `parent_turn_id`, `session_id`, `team_id` and `task_id` (all `#[serde(default)]`, so existing stores still parse); team sub-agents carry their team id and agent label, background tasks their task id (closes #382)
- feat(evolution): `evolution.stats` and `evolution.export` IPC methods plus `kervan evolution stats|export --out <path>` in the CLI, so the trajectory store is inspectable per agent/team/session instead of being write-only (closes #382)
- feat(evolution): export rows carry a `pair_id` (normalised-prompt digest) and the export reports a `TrainingExportSummary` (total/rated/chosen/rejected/neutral, `distinct_prompts`), so an unrated store can no longer masquerade as a preference set (closes #381)

### Changed

- fix(evolution): the trajectory store is byte-bounded instead of line-bounded — the old gate (256 KiB) could never be satisfied by a 500-record cap at ~10 KiB per record, so every recorded query re-read and re-wrote ~5 MB; an under-budget store is now left untouched (closes #381)
- fix(evolution): tool-input/output summaries and the prompt preview are secret-masked at _write_ time, not only at export time (closes #381)
- fix(evolution): runs with no tool calls are no longer recorded (closes #381)
- fix(evolution): the skill-candidate directory is bounded to the 200 newest candidates with a sweep on save, and `list_candidates` returns newest-first (526 had accumulated unbounded) (closes #381)

### Fixed

- fix(skills): the bundled-skill installer is crash- and concurrency-safe — each skill is staged into `<name>.kervan-stage-<pid>` and renamed into place, a displaced tree is restored if the swap fails, crashed-run residue is swept, and the whole install runs under `.kervan-bundled.lock` with a bounded wait, so an interrupted or concurrent run can no longer leave a truncated or mixed skill tree that the installer then misreads as an operator edit (closes #377)
- fix(skills): an empty or wrong `--source` is a hard error that leaves the marker untouched, instead of silently rewriting it to an empty set and demoting every installed builtin to a permanent `conflict` (closes #377)
- fix(skills): the Unix install fallback only seeds an _empty_ skills root and otherwise warns and leaves the tree alone, matching the Windows behaviour instead of blind-copying over operator edits (closes #377)
- fix(skills): the marker self-heals after an interrupted install (`Decision::Adopt` records the shipped digest when the content on disk already matches), so a crash between the last skill swap and the marker write no longer freezes future upgrades behind `preserved` (closes #379)
- fix(core): `LOCK_POLL` is `#[cfg(unix)]`, unbreaking `-D warnings` builds for the Windows target (closes #379)
- docs(skills): atomicity is documented as "old, absent for an instant, or new" rather than claiming a directory swap is atomic (closes #379)

## [2026.11.3] — 2026-11-15

### Added

- feat(onboard): `opencode-go` provider preset in the `kervan init` wizard — GLM-5.3-flash default, 1M context, `OPENCODE_API_KEY` env detection; the `x-opencode-session` header is sent automatically for `opencode.ai` gateways (closes #319)
- feat(smartui): opt-in (`export: true`) client-side CSV/markdown export for the telemetry and table panels — mirrors the rendered rows including per-agent detail, RFC-4180 quoting with a formula-injection guard, UTF-8 BOM, clipboard-with-download-fallback (closes #316)
- feat(smartui): client-side feed search/filter composed with the existing kind/tone filters (closes #317)
- feat(smartui): feed row reactions (thumbs up/down) persisted in localStorage, plus a tier-1/tier-2 persistence design note (closes #318)
- feat(scripts): `scripts/check-workspace-links.sh` — detects and repairs dangling npm workspace links (`node_modules/kervan-ipc`), which silently break the root typecheck, the husky hook, and parts of the web suite

### Changed

- refactor(skills): extract the skill-script allowance policy to `skill_script_policy.rs`; dedupe trust-gate resolution, wire skill origin, add regression coverage (closes #351, #352, #361)
- refactor(team): extract the budget/rollup subsystem from `TeamExecutor` (closes #354) and split `bin/kervan-team.rs` into modular `team_cli` components (closes #353)
- refactor(ts): type `IpcClient.request`, migrate the web logger, consolidate export helpers
- chore(core): JSON-RPC method constants, mesh/permission observability, bounded trajectories; poison-tolerant mesh locks, dead-code removal, docs-drift fixes

### Fixed

- fix(web): harden the browser surface — RPC method allowlist, sanitized markdown rendering, pinned + SRI CDN assets, security headers, error-response headers, readable RPC rejections
- fix(core): SSRF host validation for outbound fetches (`net_guard` — IPv6 literals, shared redirect loop, never buffer an uncapped 302 body) and template-name containment
- fix(core): never hold state mutexes across blocking file I/O; honor `KERVAN_HOME` in cron/evolution; serialize cron snapshot persistence; run the cron concurrency stress test under a multi-thread runtime
- fix(doctor): probe socket liveness and reconcile the `Daemon Socket` line — "Active" can no longer appear with zero live daemons, a stale socket file can never fake Active, and discovery now scans both the socket dir and the fixed-socket dir (closes #320)
- fix(catalog): handle Windows path separators in fleet status slug resolution and guard the empty fallback name (closes #315)
- fix(skills): sanitize the canonical workspace path in `BlockedByTrustGate`
- fix(mesh): reuse the `decrypt_and_parse` helper; cover trajectory compaction

## [2026.11.2] — 2026-11-14

### Added

- feat(skills): trust_gate.allow_skill_scripts opt-in for bundled skill scripts in read-only scopes, with audit events (closes #334)
- feat(skills): structured skill diagnostics + `kervan skills status` operator view for skip/hide reasons (closes #333)
- feat(skills): trust-gate project-level skill discovery — shadow-mode audit + fail-closed hiding of untrusted project skills (closes #321)
- feat(skills): scan .agents/skills/ for cross-client skill interoperability with documented precedence (closes #322)
- feat(skills): real YAML frontmatter parsing with lenient validation and diagnostics (closes #323)
- feat(skills): structured activation wrapping, bundled resource listing, micro-compaction exemption, and activation dedupe (closes #324)
- feat(skills): echo optional 'compatibility' frontmatter in the <skill_content> wrapper (closes #331)

### Changed

- fix(skills): gate the catalog skill layer and scm_list_skills on workspace trust (closes #330)
- feat(skills): enum-constrain the Skill tool name param and omit the tool when no skills are discoverable (closes #332)

### Fixed

- fix(skills): re-seed the trust-gate skill snapshot and catalog prompt on config reload / trust changes (closes #329)
- fix(api): send `x-opencode-session` header to opencode.ai gateways (400 MissingSessionID hotfix); session id stays header-only and is never sent to other providers

## [2026.11.1] — 2026-11-12

### Added

- Native Windows support (first release where Windows is native): `src/platform/` module (paths/perms/IPC) and dual-transport IPC over `interprocess` local sockets — unix domain socket behavior on unix is unchanged, Windows resolves the same names onto `\\.\pipe\kervan-*` named pipes.
- KervanDaemon Windows service (`--install-service`/`--run-as-service`, SCM shutdown) and the user-first `deploy/windows/install.ps1` (`-DaemonPath`/`-NonInteractive`/`-RunAs`, `KERVAN_SOCKET_DIR` rendezvous).
- `deploy/windows/verify-install.ps1`: self-contained verification battery for the Windows install story (build → versions → install → rendezvous parity → user-session round-trip with fail-closed check → restart → idempotent reinstall → clean uninstall), recorded PASS/FAIL into a transcript file.
- `scripts/package-windows.ps1`: bundles release binaries + pre-bundled CLI into `dist/kervan-<ver>-x86_64-windows.zip` (with `INSTALL.txt`); the Windows asset is a first-class release artifact (`docs/RELEASE.md`).
- type-12 IPC result protocol (#310); team-cli closed-pipe grace (#311).
- CLI refactor batch-2 + `/help` registry module (#312).
- test-infra green on every host (#313); web `safeDataPath` fails closed on dangling symlinks.

### Changed

- Windows install story verified on a real host and documented: README platform table flips Windows to native (named-pipe IPC + KervanDaemon service; WSL2 also works), `docs/USAGE.md` gets the native install/service-management recipe, and `docs/RELEASE.md` documents the Windows asset step plus the `YYYY.MM.MICRO` CalVer counter policy.

## [3.0.0] — Rebrand

### Changed

- **BREAKING — rebranded to kervan: clean break, see ADR #228.** The brand
  single-source-of-truth module (Rust `brand.rs` + TS `brand.ts`) flips every
  identity constant: binaries `kervan-core`/`kervan-team`, home `~/.kervan`,
  socket `kervan.sock`, env prefix `KERVAN_`, URN namespace `urn:kervan:`,
  mDNS `_kervan-mesh._tcp.local.`. Living docs, manifests, deploy units, CI
  paths, and pin tests swept in lockstep; `docs/history/**` and `_plan/**`
  are frozen as the dated record. Operator cutover requires the one-time
  state migration script (`scripts/rebrand-cutover.sh`) run with the daemon
  stopped — see the PR runbook. Version 2.1.0 → 3.0.0: the brand break IS
  the breaking change.

## [2026.11.0] - 2026-11-05

First CalVer (`YYYY.MM.MICRO`) release. The last tagged release was v2.1.0,
so this entry also sweeps in the untagged 3.0.0 rebrand (section above) and
the interim work summarized in the bullets below.

### Added

- Workspace trust gate (Phases 1–3): explicit per-workspace trust before any
  agent loop runs — a registry in the global config keyed by the SHA-256 of
  the canonical git-toplevel path, `full`/`read-only` scopes seeded into
  session tooling and team sub-agents, headless fail-closed enforcement, an
  interactive startup trust card whose safe default is Exit, a web trust
  card, and audit records (`trust.granted`/`trust.revoked`/`trust.prompted`/
  `trust.blocked`/`workspace.untrusted`) on the fleet event feed — now
  rendered in the web activity panel with distinct badge/tooltip. The code
  default stays shadow mode (`enabled=false`: audit-only); the fresh-install
  template ships `trust_gate.enabled=true` (review checkpoint), and the
  trust model is documented in SECURITY.md with an enablement runbook.
- Read-only mailbox oversight (issue #136): a bounded envelope lifecycle
  journal (drop-oldest, observability only) behind four strictly read-only
  IPC methods — `mailboxList`, `mailboxDetail`, `mailboxThread`,
  `mailboxHealth` (aliases `mailbox.*`) — and a three-pane email-client
  panel in the web gateway with provenance attestation badges, correlation
  thread views, and per-peer depth/capacity health. No mutation surface
  exists by construction.
- Lean sub-agent system prompt (issue #141): team sub-agents receive a
  names-only skill list (`load_skills_for_prompt_lean`) plus the user
  profile instead of the full inherited prompt (complete skills registry
  plus the team-orchestration guidance block sub-agents cannot act on),
  via the new `teams.lean_subagent_context` knob (default `true`);
  `false` restores exact full inheritance.
- Onboarding: `kervan init` first-run wizard with a verify-before-save
  probe (#258) — guided config bootstrap whose probe validates the settings
  before they are persisted.
- Dependabot dependency automation (#239): weekly grouped cargo / npm /
  GitHub Actions bumps plus patch-level security updates, wired into the
  repository (config + runbook).

### Changed

- Versioning umbrella (issue #232): CalVer adoption — the single monorepo
  version moves to `YYYY.MM.MICRO` starting at `2026.11.0`, sourced from
  `kervan-core/Cargo.toml` and stamped onto every Node workspace manifest by
  the new `scripts/release-sync-version.sh` (see docs/RELEASE.md). `--version`
  is unified across all three surfaces: `kervan-core` and `kervan-team` now
  print the Cargo version plus a compile-time `git describe` build suffix
  (`+3.g1a2b3c4` past a tag, `-dirty` on a modified tree, empty on git-less
  builds) via `build.rs`/`brand::display_version()`, and `kervan-team` gains
  `--version`/`-V` plus a version footer on `--help`; the `kervan` CLI drops
  its stale hardcoded "2.1.0" and reads the package manifest instead.
- Rebrand delivery: the baoclaw → kervan rebrand (code, fleet, remote, brand
  layer) shipped as the untagged [3.0.0] entry above; this is the first
  tagged release to carry it.
- Mesh/fleet hardening wave: distributed fleet fixes from the interim sweep
  plus dependency bumps — `mdns-sd` 0.20 (`ResolvedService`/`ScopedIp` API),
  `curve25519-dalek` 5.0, and an ed25519-dalek 3.0 keygen hardening —
  keeping LAN discovery and the sovereign identity current.

### Security

- Legacy mesh state migration no longer imports the node identity or peer
  registry from the process working directory (#104). The only automatic
  source is `<state_dir>/workspace/.kervan/`; sources must be regular,
  daemon-owned, not group/world-writable files that parse as the expected
  schema. A planted `<cwd>/.kervan/mesh_identity.json` is reported in a
  warning and must be copied manually after inspection.
- Supply-chain remediation (#238): removed the `docx-rs` dependency in
  favor of a hardened internal extractor (quick-xml 0.41), bumped `zip` to
  9.3.0 (GHSA-m665-v7pm-7grj, GHSA-8hxf-qr8p-62x4), patched `rustls`, and
  closed all six open Dependabot alerts.

## [2026.10.13] - 2026-10-13

First calendar-versioned entry; it covers the catalog, team, config, memory,
and fleet-mesh waves shipped since 2.1.0 (Plans 1–23E).

### Added

- Unified asset catalog: URN addressing, provenance index, a staleness and
  freshness engine with `--if-stale` gates, and pluggable layer adapters
  (Plans 1–3).
- Event-sourced catalog on SQLite (`catalog-events.db`): fold reconciliation,
  crash-safe batch appends, resumable watch streams, causality graph and
  time-travel (`catalog why`, `--at <seq>`), and cross-project fleet status
  (Plans 4–10, 16).
- Cognitive memory: ADR/RFC decision extraction (`category: "decision"`),
  episodic staleness cases, and the unified cognitive & deliverable search
  tool with RRF fusion (Plans 18, 19, 22).
- Runtime tools: `ProjectTool`, `CronTool`, `TaskTool`; DAG teams on
  `petgraph::StableDiGraph` with ephemeral git worktrees (Plans 11–14, 20).
- Config evolution: typed schema, hot reload and `config.set` IPC, a
  TypeScript config SDK shared by all gateways, 5-tier scoping, and launch
  flags (Plans 20B–20E).
- Distributed Fleet Mesh: sovereign Ed25519 identity with Noise transport,
  LAN discovery and the pairing Consent Gate, cross-host event-bus bridge,
  remote team dispatch (stream 0x05) with Ed25519 attestation and sandbox
  worktrees, distributed abort (stream 0x07), and federated omni-search
  (stream 0x08) (Plans 23A–23E).
- Web gateway: SmartUI in-chat components, streaming UX (stick-to-bottom,
  coalesced re-render, streaming caret), and theme-token hygiene enforced by
  a regression test.
- Telegram v2 gateway migration onto the unified Gateway SDK.

### Changed

- Mesh wire-or-remove: the mailbox (stream 0x04) and CAS (stream 0x06)
  surfaces were deleted, distributed abort now owns stream 0x07, and
  federated search is wired end-to-end.
- Remote team dispatch resolves affinity and capabilities against connected
  peers, fails loudly on a miss, and verifies results cryptographically;
  `fallback_local` is the explicit opt-in for local execution.
- The shared `stream/event` ownership predicate now lives in `baoclaw-ipc`
  and is used by both the Telegram and web gateways.

### Fixed

- Telegram and web gateway cross-run message duplication (stream/event
  ownership stamping) with in-flight turn counting for terminal events.
- Web gateway: zero undefined theme tokens across all 13 themes and
  comprehensive `prefers-reduced-motion` support.
- MCP server configs always carry their `config_path`.

## [2.1.0] - 2026-08-27

### Added

- Evolution Engine workflows and task management.
- Telegram v2 gateway transport and daemon session support.
- Improved TUI status and abort handling.
- Shared structured logging for Feishu, Telegram, WhatsApp, and IPC.
- Gateway test coverage for message formatting, splitting, and IPC behavior.
- CI typechecking, gateway tests, and gitleaks secret scanning.

### Security

- Fail-closed Telegram and Feishu chat allowlists.
- Owner-only permissions for WhatsApp session credentials.

### Fixed

- Systemd deployment paths and command execution status handling.

## [2.0.0]

### Added

- BaoClaw v2 daemon, gateway, and TUI architecture.
