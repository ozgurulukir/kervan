# Changelog

All notable changes to Kervan are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning is calendar-based (CalVer, `YYYY.MM.MICRO`) since 2026.11.0;
earlier releases used Semantic Versioning (the 2026.10.13 entry was
calendar-dated, and the 3.0.0 rebrand returned to semver with its major bump
encoding the break).

## [Unreleased]

## [2026.12.2] — 2026-12-22

A major architecture and UX release replacing the Node/TS web gateway with a native Rust **`kervan-web`** Axum binary, introducing the shared **SolidJS `ui/`** frontend, shipping the **Tauri v2 `kervan-desktop`** shell with multi-platform release bundles, and landing a broad wave of compaction, security, tool-contract, and gateway hardening.

### Breaking / Migration

- **Web gateway runtime replaced by Rust `kervan-web` (#1230–#1235, #1254, #1260, #1262, #1263, #1265–#1267, #1277, #1283).** The Node/TS web server and legacy `gateways/web/public/` tree are retired. `install.sh` and the release archives now ship the compiled `kervan-web` binary alongside `kervan-core` and `kervan-team`, and stage the built `ui/dist` bundle into `$KERVAN_HOME/web/ui/`. Operators upgrading from `2026.12.1` should run `./install.sh` (or `install-release.sh`) and restart `kervan` and `kervan-web-gw` so the stale `~/.local/bin/kervan-web` tsx launcher is replaced.
- **Chinese documentation removed.** `README.zh-CN.md` was dropped and the remaining deployment READMEs were translated to English to reduce maintenance drift.

### Added

- **Shared SolidJS UI frontend (`ui/`, `kervan-ui`) (#1236–#1239, #1268, #1270–#1272, #1274).** Replaces the legacy static JS frontend with a strict TypeScript + Vite + SolidJS app featuring a `Transport` abstraction (`WebSocketTransport` and `TauriTransport`), `ts-rs`-generated wire types (`npm run generate:ui-types`), CSP-safe vendored assets (`script-src 'self'`), multi-tab chat, streaming transcripts, right-side split panels (Diff, Mailbox, Graph/DAG), and inline SmartUI rendering.
- **Tauri v2 desktop shell (`kervan-desktop`) (#1240, #1273, #1275, #1276, #1284).** Bridges `ui/dist` directly to `kervan-core` over UDS/named-pipe IPC with least-privilege commands, native file picker, system tray, persisted window bounds, Kervan emblem icons, and a CI release matrix (`.deb`/`.rpm`, `.app`/`.dmg`, `.msi`/NSIS).
- **Root Cargo workspace (#1229, #1254).** `Cargo.toml` and `Cargo.lock` now live at the repo root covering `kervan-core`, `kervan-web`, and `kervan-desktop` (build output remains in `kervan-core/target/`).

### Changed

- **Unified UI design system across web and desktop.** Redesigned chat shell, sidebar, composer, loop indicator, SmartUI cards, modals, and panels with unified SVG icons, layered CSS tokens, and reactive sidebar project active highlighting.
- **Release & install packaging (#1278, #1284).** `ci.yml` tag legs (`release-build`, `release-macos`, `release-windows`) publish archives containing `kervan-core`, `kervan-team`, `kervan-web`, and `web/ui/`; `desktop.yml` attaches native desktop bundles to the GitHub Release on `v*.*.*` tags.
- **Documentation refreshed.** `README.md`, `docs/USAGE.md`, and guides updated for the SolidJS UI, desktop shell, Rust `kervan-web`, and CLI-only phrasing.
- **Module splits and cleanup (#1243, #1251).** Split daemon `startup` / `shared_client` and tool catalog / executor dispatch into focused modules; removed orphaned legacy CSS test helpers.
- **Dependencies (#1242, #1257, #1264, #1174–#1176, #1180).** Bumped `mdns-sd` (`0.22.1` → `0.23.0`), `tracing` (`0.1.44` → `0.1.45`), `tracing-subscriber` (`0.3.23` → `0.3.24`), `flate2` (`1.1.9` → `1.1.11`), `rusqlite` (`0.43.0` → `0.44.0`), `semver` (`7.8.5` → `7.8.6`), and `@whiskeysockets/baileys` (`7.2.1`) / `libsignal` (`7.0.1`).

### Fixed

- **Compaction errors now surface visibly in the UI.** Emitted `compactError` frames with actionable error messages from `kervan-web` instead of leaving transcripts stuck on `Compacting...`.
- **SmartUI list elements and slash-command replies fixed.** Rendered SmartUI list tags via Solid `<Dynamic>` (fixing `e is not a function` runtime errors), unwrapped daemon list envelopes across management panels, aligned panel/modal styles with the design system, and formatted slash-command replies without raw emojis or stray JSON fences.
- **System notices and loop indicator alignment fixed.** Replaced raw emojis in system rows with icon badges and preserved horizontal centering for standalone loop-header rows.
- **WebSocket disconnect writer leak resolved.** Fixed a writer leak on disconnect in `kervan-web` and restored UI styles, sidebar, and right-side split panels.
- **Engine, compaction, and stream hardening (#1172, #1173, #1178, #1183, #1184, #1198, #1207–#1209, #1248, #1252).** Unified compaction split policy and persistence, prevented committing partial summaries on abort/error, flushed trailing SSE events, attributed cached prompt tokens, surfaced dropped tool calls, enforced grace/budget month resets, recorded first-token latency and timeout phases, and bounded live transcripts.
- **Core, catalog, memory, and IPC hardening (#1182, #1185, #1186, #1190–#1193, #1211, #1213, #1214, #1218, #1219, #1223, #1226, #1244, #1247, #1280).** Locked config RMW cycles and failed loud on corrupt global config; unified NDJSON frame caps; made `ts-ipc` connect lifecycle finite and bounded; fixed DAG slot/schedule bookkeeping and detached engine timeout aborts; folded external catalog writes safely; made memory decay idempotent and archive writes fail loudly; refined RPC error contracts and lock scoping.
- **Gateways & web hardening (#1164, #1165, #1199–#1202, #1212, #1221, #1224, #1227).** Opened diff panel on demand; derived expiring session cookies and throttled auth/upgrade refusals; hardened Feishu authorization, Telegram result handling, and WhatsApp quoted-media/reconnect handling.
- **Tool contracts & CI portability (#1177, #1194, #1203, #1222, #1225).** Silenced self-alias warnings, enforced read-only tool contracts and cwd approval spelling, and made shell guards, Windows path checks, and release artifact tests deterministic.

### Security

- **Provider error scrubbing and secret/sandbox containment (#1181, #1187, #1195, #1197, #1210, #1216, #1217, #1228, #1249).** Scrubbed provider errors with all resolved secrets, applied configured scrubbers across telemetry, search, and structured feed paths, canonicalized deny targets, narrowed sandbox mounts, covered credential variants and proxy secrets, used real `gh` argv, and contained discovery/evolution paths.

### Upgrade notes

- Run `./install.sh` (or `scripts/install-release.sh`) and restart **both** `kervan` and `kervan-web-gw` (plus any chat gateways). Because `kervan-web` is now a compiled Rust binary serving `ui/dist`, the old Node launcher must be replaced and the UI bundle staged into `$KERVAN_HOME/web/ui/`.
- No config migration is required.

## [2026.12.1] — 2026-12-15

A release about **trust that tells the truth and Windows that installs itself**: fresh installs fail closed, the web sidebar creates and curates workspaces, Windows gained a self-contained destination install and a per-user Scheduled Task default, and a long tail of provider, telemetry, and team-executor hardening landed behind it.

### Changed

- trust: **fresh installs now fail closed (`trust_gate.enabled: true`), while existing configs stay untouched** (#890). Creating a missing `config.json` (in `kervan-core` and on first-run `kervan init`) seeds `trust_gate.enabled: true`, while `TrustGateConfig::default()` stays `false` so existing configs omitting `trust_gate` are never silently flipped on upgrade. `kervan doctor` now displays the `Trust Gate` state.
- trust/config: **registered `trust_gate.enabled` as a privileged global-only config key and surfaced config paths across CLI and gateway** (#938). `kervan trust list|add|revoke` now prints `config: <path>`, daemon startup logs `trust_gate.enabled` + config path, and `initialize` returns `config_path` / `kervan_home` so `kervan-web` logs the daemon config path and warns on split `KERVAN_HOME`.

### Fixed

- review follow-ups: **closed the remaining non-blocking findings from the #941–#946 review wave** (#941, #942, #943, #944, #945, #946). Web workspace admission now refuses dot-prefixed segments and the Kervan state root even inside an allowed root (`4403` / `workspace-not-allowed:sensitive`), the browser refusal names config knobs instead of host paths, and launcher tests execute a stub to pin the actual root defaults. Daemon config mutations (`config.set`/reload, trust add/revoke, telemetry toggle) now use `SharedState.config_path` rather than a freshly re-resolved default; `doctor` labels its value as config-file state, warns on daemon divergence via `health.config_path`, and fails on strict invalid JSON. Windows `config.json` gets an unconditional SYSTEM+Administrators DACL and LocalSystem detection survives a failed token lookup. A per-session model chosen with `kervan model set` now survives daemon restart (explicit `initialize` override wins). Mesh CLI rejects flag-looking `--projects`/`--tier` values, the deny-all hint only appears for genuinely empty scopes, registry persistence no longer holds the write lock across disk I/O, and team/mesh fallback wording distinguishes daemon rejections from transport failures. Two deliberate dispositions remain documented: the installed launcher still defaults `KERVAN_WEB_DEFAULT_ROOTS` to the user's home (admission is what was narrowed), and restored models update `session.info` only — task/team model reads still follow config until an explicit switch.
- windows: **`-Mode Auto` on an existing `KervanDaemon` service now stays `MachineService`, so an interactive self-elevated upgrade no longer fails with "service already exists"** (#943). `Resolve-WindowsInstallMode` checks the SCM before falling back to `[Environment]::UserInteractive`, keeping the passwordless ScheduledTask default for genuinely fresh installs. The Windows-only scheduled-task suite now runs on `windows-latest` (it only skipped on Ubuntu), a CI guard pins that wiring, and `verify-install.ps1` restarts the service in `finally` when its fail-closed probe throws.
- windows: **interactive Windows installs now default to a per-user Scheduled Task (`-Mode ScheduledTask`) while preserving `-Mode MachineService` (`LocalSystem`/`CurrentUser`), automatically repair legacy locked `home\.kervan\workspace` ACLs on upgrade, and drop privileges (`runas /trustlevel:0x20000`) in `verify-install.ps1` `ROUNDTRIP`** (#940, #939, #830). `install.ps1` and `deploy/windows/install.ps1` accept `-Mode Auto|ScheduledTask|MachineService`, defaulting interactive desktops to a passwordless `AtLogOn` interactive task (`deploy/windows/scheduled-task.ps1`) so operator Credential Manager/`gh auth` works out of the box without error 1069/7038; `startup.rs` logs process principal + `KERVAN_HOME` + workspace visibility via `platform/identity.rs`. Under `LocalSystem`, `Repair-OperatorWorkspaceAcl` keeps `config.json` owner/admin-only while ensuring the installing operator can traverse `home\.kervan` and read `workspace\`, printing an explicit operator-readability verdict and fixing the `deploy/windows/README.md` `icacls` snippet to scope to `config.json`.
- sessions/model: **made model switching per-session addressable (`switchModel` optional `session_id` and one-shot `kervan model list|set <session> <model>`) and unified observability on the session/turn truth** (#925). `scm_session_info` and `scm_session_cost` now read `engine.get_model()` instead of `shared.kervan_config.model`, `run_query_loop` updates telemetry's per-turn model from `fallback_controller.current_model()` on stream responses so failover turns record accurately, `health` carries non-blocking `session_models` surfaced by `kervan diag`, and busy `-32002` switch refusals attach structured `{ session_id, current_model, requested_model, deferred: false }`. Config reload docs (`USAGE.md`, `CONFIGURATION.md`) clarify that reloading updates defaults for new sessions while live sessions keep their chosen model until switched.
- doctor/probe: **`kervan doctor --probe` and `kervan init` no longer raise false "model not in provider list" warnings for models past index 25** (#924). `providerProbe.ts` parses up to `MAX_PARSED_MODELS` (1,000) before slicing `ProbeResult.models` to `MAX_LISTED_MODELS` (25), and `matchesProviderModel` supports exact or `owner/`-prefixed matches against the full list.
- mesh: **approved first-encounter peers stayed unusable (`allowed_projects: []` displayed as `*` with an ephemeral inbound endpoint)** (#918). `HandshakeHello` now carries optional `listen_port`, inbound first-encounter evaluation records `<remote_ip>:<listen_port>` instead of the connection's ephemeral source port, `meshPeers`/`kervan mesh peers` render empty `allowed_projects` accurately as `none (deny-all)`, `meshApproveConsent` accepts optional `--projects`, `meshSetProjects` (`kervan mesh set-projects`) sets or clears project scopes, and project-authorization denials name `kervan mesh set-projects <alias> <project>` when `allowed_projects` is empty.
- mesh/discovery: **rejected discovery beacons collapsed into a generic signature warning with no `mesh status`/`scan` visibility** (#914). Beacons now include `proto: 3` on mDNS TXT and UDP payloads, classify fail-closed rejections into `skew` / `parse` / `format` / `signature` with observed clock delta or legacy wire-format mismatch details, and expose bounded per-alias counters via `meshStatus` (`beacon_rejections`) and `meshScan` (`rejections`).

- hardening: **bundled non-blocking follow-ups from prior code review waves** (#898). `kervan-team` clarifies connectivity failures as `"Daemon is not reachable"`, `kervan mesh` only falls back to the local registry on transport unreachability (propagating explicit daemon rejections and `unpin_peer` errors), `shell_usage` batches upserts inside one SQLite transaction, `detect_git_remote` logs git spawn failures distinctly, `projectsList` avoids duplicate trust-entry matching and drops malformed/non-array project rows cleanly instead of emitting null placeholders or wiping the sidebar, `SmartUI.flatToTree` / `renderSpec` guard cycles, excessive recursion depth, and node budgets, and TUI / CLI / Telegram thinking previews degrade `smartui` fences before rendering (extracted `gateways/telegram/src/thinkingPreview.ts`).
- projects/web: **a default install painted a red `no trust` on every sidebar row of a workspace that plainly runs** (#887). `TrustGateConfig` ships `enabled: false` — "phase 1 ships the engine in shadow mode" — where `gate()` returns `ShadowPass` before the registry and `PermissionBridge` is seeded `Unchecked`, so no entry is consulted, none is needed, and nothing is refused. `trust_scope` nonetheless reported only the registry state, so every row read `none` and `public/projectsPanel.js` drew that as `no trust` in `--red`. The field now carries the **effective** scope: `off` while the gate enforces nothing, `none` only when an entry is genuinely required and missing. Reporting the composed fact in the daemon, instead of adding an "is it enforced" flag for every surface to combine correctly, is the point — a surface that has to reason across two fields is one wiring slip away from the same false alarm. `off` also skips the hashing and `canonicalize` that the registry match would cost once per row, and `kervan trust list` stays the place the registry itself is read.
- catalog: **the declined-flush CAS restore was only covered after convergence, so a flush that ignored the CAS could have been corrected by the worker before any assertion saw it** (#859). A new `Notify`-gated worker parks inside the getter; the test schedules a second export (generation bump), calls `flush_now` with the older snapshot, and asserts the file contains no stale entry **immediately**, before the worker is released — then releases it and asserts the fresh snapshot wins. The generation reservation now uses `checked_add` instead of `wrapping_add`, so an (unreachable) `u64::MAX` generation declines the flush instead of wrapping into a lower generation.
- observability: **`kervan diag` labelled the CLI's own pid as if it were the daemon's**, and two health gauges answered with wrong numbers (#858, #863). The `Local:` line printed `process.pid` from the probe, which changes every invocation, while the daemon payload carried no pid at all; the health payload now reports the daemon `pid` from `ProcessStats`, and `diag` prints `daemon pid` and `cli pid` as distinct values so an operator reconciling against `systemctl`/`ps` no longer has to conclude by hand that the daemon restarted. `blocking_in_flight` was removed rather than left as a field that could only read ~0: the sole instrumented site was the sample itself, and the guard had already dropped before the value was read. `cpu_pct` now waits for a window of at least one second before reporting (a sub-millisecond window could read as thousands of percent), and `loop_lag_p99_ms` uses nearest-rank instead of `((len-1)*99)/100`, which under-reported small rings.
- crash-report: **every `health` / `sessionsList` probe opened and parsed every crash artifact just to learn its role**, and rotation counted test artifacts toward the retained cap (#862). Test panics now write under `crash/test/`, a subdirectory the shallow scan never descends into, so a probe reads only the newest real artifact's body; rotation likewise never sees them. The ~230-line inline test module moved to `logging_tests.rs` through the `#[path]` pattern.
- tools: **an out-of-cwd write failed with a bare boundary error while the executor already had the tested remedy one layer away** (#871). The tool-level path validator returned only "Path '…' is outside the allowed working directories", pre-empting the executor's message naming `permissions.additional_write_dirs`/`additional_search_dirs`; a direct caller (or a workflow like `github-triage` writing to `/tmp/<stamp>/`) had no signal that a supported knob or an interactive grant could allow it. `resolve_and_validate_path` now takes a `Read`/`Write` mode and names the matching knob plus the interactive-grant path in one message, drops the duplicate string, and the write/read/notebook tests pin the remedy (the write message must not suggest the read knob, and vice versa). The boundary itself is unchanged.
- tools: **the shell tool was named `Bash` on Windows, where it actually runs `pwsh`** (#870). The name is the first token a model conditions on when choosing syntax, so a Windows agent faced with `Bash` emitted `ls`/`grep`/`&&` for a PowerShell child. The advertised name is now `Shell` on every platform; `Bash`, `sh` and `pwsh` stay dispatchable aliases, existing `Bash(...)` permission rules and whole-tool allow grants are normalized to `Shell` rather than silently ignored, and removal accepts either spelling. Skill-script activation recognizes the canonical name (an internal `BashTool` string is still refused), tool-health/telemetry record the canonical name, the CLI formatter renders `Shell` as a shell command, and the docs/skills that spelled `Bash` rules now say `Shell`. Config keys `bash_max_timeout_ms`/`bash_env_allowlist` keep their names because they describe the shell implementation, not the tool surface.
- init/web: **first-run Web UI onboarding required hand-editing `web.token`** (#864). With neither `KERVAN_WEB_TOKEN` nor a configured token, `kervan-web` generated an ephemeral in-memory token and redacted it from the URL it printed, so the browser could never be opened from that run. `kervan init` now calls `ensureWebToken` before saving: an empty token becomes 16 random bytes (32 hex chars) in the existing 0600 atomic config write. An existing token is never rotated, and the token itself is not printed (only a line saying it was stored). Tests cover generation, non-rotation on a second init, and the owner-only mode on POSIX.
- mesh: **`kervan mesh remove`/`unpair` and `set-tier` were advertised in `docs/INTERNALS.md` but rejected by the TypeScript launcher, and `unblock --tier` did not exist there either** (#865). The daemon RPCs and the Rust binary already had them; only the TS dispatch (both the `/mesh` CLI and the gateway bridge) was stale. The TS surfaces now call `meshRemovePeer`, `meshSetTier`, and `meshUnblock{tier}`, `peers` honors `--approved`/`--blocked`/`--tier`, and `approve`/`unblock` accept `--tier` as well as the positional form. The three hand-maintained command lists are replaced by `ts-ipc/mesh/commandSpec.ts`, which also renders the usage/help text; a parity test parses the `#[serde(rename = "mesh*")]` methods from `router.rs` and fails if a daemon mesh RPC has no TS subcommand.
- sessions: **an archived id was re-created as an empty session with no way for the client to tell it apart from a brand-new one** (#860). `get_or_create_unlocked` matched `SessionLoadError::Archived`, logged it, and returned `resumed: false`; the initialize result now carries `archived: true`, the daemon skips the transcript fallback for an archived id so it cannot adopt another same-surface transcript, and the TS `InitializeResult` types `resumed`/`archived`/`reconnected` instead of leaving them as unknown keys. The dead checked-loader/restore methods with no live caller were removed rather than left as a parallel implementation.
- sessions: **an archived generation could be deleted in the same retention pass that archived it** when `session_archive_max_days < session_retention_days`, because the archiver preserves the source mtime and pruning judged age by that mtime (#861). The move now stamps a fresh mtime, so `session_archive_max_days` means "days since it entered the archive"; the lifecycle lock is released before archive deletion so a large prune no longer blocks live session creation. On Windows, where the daemon singleton is a fail-closed marker rather than a kernel `flock`, `deploy/windows/README.md` now documents the manual `daemon.lock` recovery step.
- windows: **a stale `daemon.lock` blocked every restart after an unclean exit** (#866). The non-Unix singleton treated an existing marker as live unconditionally, so a pid that no longer existed still produced "another kervan daemon owns state root" until the operator deleted the file by hand. Windows now takes an exclusive `LockFileEx` on the lock file for the guard's lifetime, exactly as Unix holds `flock`: the kernel releases the range when the process dies, so a crashed daemon's pid hint is harmless and two starters cannot race through a check-then-delete reclaim. `windows-sys` gains the FileSystem/IO features the lock needs, and the Windows target passes `cargo check --all-targets`; the cross-platform test still writes `u32::MAX` as the hint and proves it is reclaimed.
- projects: **`projectsNew` registered the workspace and wrote `.kervan/` before the trust gate refused, then returned an error that said nothing had happened** (#867). The gate now runs first (`check_client_workspace`, shared with the switch path), so an untrusted target produces the same `[trust-deny]` refusal with **zero** registry entries and no `.kervan/` scaffold. The regression test drives the extracted `create_project_workspace` with an enabled empty gate and asserts both remains absent, and again with a Full entry to prove the trusted path still scaffolds.
- projects/web: **the sidebar could list workspaces but not create one, and the trust step was invisible** (#868). A "New workspace" form submits the slash bridge rather than adding `projectsNew` to `rpcAllowlist.ts`; `/projects new … --trust --scope full|read-only` runs `trust.add` then `projectsNew` in one ordered command, and each row shows `Full` / `read-only` / `no trust` from a new `trust_scope` field on `projectsList`. The daemon's refusal is surfaced verbatim. The CLI `/project` module was already wired through `commands/index.ts`; it gains the matching `prune` action and help text.
- projects/sidebar: **35 flat rows, 23 of them dead, with no way to curate them** (#869). `ProjectRegistry::list()` now sorts by `last_accessed` descending (newest-created, then id as tie-break), and that same list is what `projects_remove` indexes, so a row number can never mean two workspaces. The panel adds a per-row remove button that submits `/projects remove <id>` (never an index), disables it with the reason when `active_teams` is non-empty, collapses `exists === false` rows behind one "N not openable" summary, and offers `/projects prune` to unregister them all. No stored `hidden` field: dead-row grouping is derived from the existing `exists` contract.

- repo: **the same commit passed on Linux and failed on a Windows checkout, because the checkout did not hold the same bytes** (#873). Git for Windows defaults to `core.autocrlf=true`, so every text file arrived as CRLF while the repository — and CI — held LF. Nothing in the shipped code cared, but the web suite reads its own `public/` sources back and asserts on them: an `indexOf(".sidebar-btn,\n  .jump-latest,")`, an `/keep: \(row\) =>\n/` regex, and a sha256 per vendored bundle in `vendorManifest.test.ts` — three of 753 cases red on Windows only. The fix is one canonical line ending instead of 753 normalizations: `.gitattributes` sets `* text=auto eol=lf`, so both platforms hold identical bytes, a hash of a checked-in file is a hash of the same file everywhere, and a CRLF `*.sh` can no longer become a `bad interpreter`. It also makes the documented local gate honest on Windows, where `npx prettier --check .` passes now without the `--end-of-line crlf` workaround — that workaround was the tell that the checkout, not Prettier, was what differed. Two Windows failures the same run exposed are fixed rather than skipped: `staticScope.test.ts` compared ESLint's backslash paths against a POSIX-shaped file set and so failed a bundle that lints clean, and `parseDataFile`'s `O_NOFOLLOW` guard — `undefined` on Windows and `?? 0`-ed into "follow the link" — now refuses a symlink by `lstat` too, so the platform whose `open()` cannot express the flag is no longer the one where the refusal silently did nothing. The live data channel's allowlist and containment policy moved to `gateways/web/src/dataPath.ts` to keep the channel inside the file-length budget. An existing checkout does not re-materialize on its own — `git checkout-index --all --force` (or a fresh clone) rewrites it, and `git ls-files --eol` reporting no `w/crlf` entry is the proof it did.

- permissions: **"Always allow" re-prompted forever on a tool whose input is unique per call** - reported against `MemoryTool`, where every save carries different `content`. All three interactive surfaces answer an "always allow" by echoing the tool name from the prompt (CLI `[a]`, TUI `rule: request.toolName`, gateways "always allow this tool"), and the matcher has always read `rule_content` = tool name as "every invocation of this tool" - but the executor threw the echo away and persisted the approved input's exact JSON instead. For `MemoryTool` (and `TaskTool` start, `WakeTool`, `CronTool` add, in-cwd writes) an exact-input rule can never match the next call, so the operator was asked again every time and `config.json` collected one dead rule per approval. The grant is now one of three explicit shapes in `tools/allow_always.rs`: whole-tool when the surface echoes the prompted tool name (verified against the tool the prompt was about, never trusted, so `rule: "*"` still mints nothing - #442), the approved input's exact JSON otherwise, and **no grant at all** for an input that cannot be scoped (#872). That last arm also fixes a security hole: "unscopable" used to mean `rule_content: None`, which the matcher reads as *every* invocation - approving `Bash` once for `ls *` silently granted all of `Bash`, persistently, under the name `derive_allow_always_rule_never_yields_a_blanket`.
- gates: the **macOS platform smoke went red intermittently** on `engine::session_dirs::tests::live_foreign_owner_blocks_and_a_crash_leftover_is_reclaimed` (run 47166907483, `session_dirs_tests.rs:67`), and the message it printed was the confusing part: "another kervan daemon owns state root <tmp>/state" with no pid, a microsecond after the same test asserted no live owner. The test reused one state root for two unrelated scenarios, so its reclaim assertion depended on the OS having already released a lock this process took itself — not something a reclaim is allowed to rely on (a reclaim is a fresh start finding a pid hint with no holder). The scenarios now own separate roots, the leftover variants are unparseable or dead by construction, and the refusal is built from what the lock file can prove: `lock_refused` reports `this process`, `another kervan daemon (pid N)`, or `a process daemon.lock does not name` — the last being exactly the state the flake surfaced, now pinned by a unit case instead of invented as a daemon nobody can find.
- gates: the **pre-push hook failed on a Windows checkout**, and not for a Windows reason. Its `kervan-ipc` step ran the `probeDaemonSocket` case from `daemon.test.ts`, which asserts that *no* daemon answers the fixed rendezvous socket while dialing the ambient one — so it passed on an idle machine and failed on every machine actually running Kervan (macOS included, where `$XDG_RUNTIME_DIR` moves nothing). The case now pins `KERVAN_SOCKET_DIR` and `XDG_RUNTIME_DIR` at a temp dir through `withSocketRoots()` in `ts-ipc/socketTestSupport.ts`, making it hermetic on Linux and macOS, and reports a skip with its reason on win32, whose connect path is the machine-global `\\.\pipe\kervan-kervan.sock` that no environment seam relocates. `daemonStatus.test.ts` shares the same helpers instead of keeping a private copy of each.
- whatsapp: **credential adoption failed on Windows whenever the state-root `whatsapp-auth` directory already existed - even empty.** The migration renames the legacy directory onto the state-root one, and `rename` cannot replace an existing directory on Windows (`EPERM`), so the gateway reported "Could not move the WhatsApp credentials ... the legacy files are left where they are" and left the operator to move them by hand. The POSIX path was only "fine" because `rename` replaces an *empty* directory there, so this was one behaviour per platform for no reason: the empty target is now removed before the rename, and `rmdir` refuses a non-empty directory, so a target with anything in it is still left untouched and the failure is still reported. The two POSIX-mode assertions in the same suite (pid file `0600`, log directory `0700`) were checking the platform rather than the code - Windows reports `0o666` for every file and directory - so they now report a skip with that reason instead of failing, and still assert on Linux and macOS.


- api/engine: **provider-native request building and stream hardening** (#1055, #1068, #1079, #1116, #1130, #1138, #1139, #1140). OpenAI requests are built natively and SSE is normalized; OpenRouter `reasoning_details` survives the tool loop (including when interleaved with stream deltas); Anthropic `signature_delta` is captured onto thinking blocks, signature-only replay is pinned, and signed empty thinking blocks are preserved through reasoning stripping. Ingest guards reject empty deltas and phantom tool blocks, and the `reasoning_details` estimate is capped.
- api: **deleted production-dead `ApiError` classification methods and closed the protocol cleanup** (#1055 slice 4, #1141, #1142). The retained engine surface is documented in `protocol.rs` so the next reader does not resurrect the dead free functions.
- instructions: **project instructions reload per turn when the files change, and the user-level `AGENTS.md` became the global instruction layer** (#1095, #1098, #1157). The `USER.md` channel was dropped; turn start stats the four instruction candidates and refreshes on change, so edits take effect without a daemon restart. `QueryEngine` construction in tests is isolated from the real user-level file.
- web: **a real composer shell and a diff panel that shows what actually ran** (#1083, #1085, #1089, #1090, #1093, #1160). Icon rail + capped list, pill composer with IME-safe Enter, slash menu, per-tab prompt history, send state, auto-grow, and paste/drop staging; wide screens hide the rail fallback, oversized dropped/pasted documents raise one refusal dialog, a missing `slashMenu.js` is announced at boot, and the diff panel extracts `Shell` text before its gate and renders per-file sections instead of JSON-escaped output.
- telemetry/observability: **every turn is attributed to its spawning path, and lifecycle skips land in the events feed** (#1105, #1115, #1118, #1119, #1128, #1129, #1133, #1134). `health` covers the stateful kit; cron/task/team-skip/wake-skip lifecycles emit into the feed; watchdog/probe timeouts are sanitized, the Telegram settle hook is bounded, and double-send is suppressed. REPL `/telemetry stats` routes through the shared formatter, per-origin turns/tokens and event origin tags show in the CLI, promise-nudge aggregates ride the `telemetryStats` payload, and the read-only reply cluster split into `telemetry_reply.rs`.
- engine: **the promise guard learned its edges** (#1054, #1058, #1059, #1065, #1117). Provider-gated OpenAI dialect + structural guard, telemetry and a mid-task pending-work trigger; trivial openers and stale todo stores are skipped, question trailers are tolerated, and todo attribution is pinned by direct tests.
- turn lifecycle: **WhatsApp and Telegram turn handling migrated onto the shared `TurnSession`** (#959, #1038, #1042, #1043, #1050, #1070, #1115). Awaited `onSettled` hooks and an opt-in `settleHookTimeoutMs` bound; WhatsApp queue semantics (disconnect drain, unshift budget) pinned by glue-branch tests.
- permissions: **headless engines inherit the operator's bridge, and the default write boundary gained the OS temp dir** (#1094, #1097, #1100). Agent writes to state-root instruction and config files are denied; seed-to-admission coverage pins the temp scratch grant across the bin/lib seam.
- team: **every team run is published to the shared `TeamManager`, and the executor's dispatch seam landed** (#958, #1045, #1049, #1069, #1093, #1121, #1131, #1152). One spawn dispatch serves parallel/sequence/DAG modes behind a shared preamble and budget-breach check; the Graph & DAG panel sees live runs; `dispatch_agent`/`absorb_outcome` extracted with wire-pin key-set equality, per-mode remote wire fields, budget-skip emit order, sequence merge chaining, preamble-failure close, DAG pool ordering, live-handle publication, and the unreachable-sweep classification all pinned.
- mesh: **the kit seam unified and peer display sanitized** (#960, #987, #995, #998, #999, #1000, #1002, #1006, #1007, #1008, #1017, #1018, #1019, #1025, #1026, #1031, #1032, #1033, #1036, #1037, #1041, #1044, #1046, #1047, #1077, #1123). Router legs install as one bundle, the stack binds on a late-bound cell, and `MeshStack::start` collapsed the `SharedState` handles; beacon `node_urn` binds to `node_id`, aliases are scrubbed from logs and display, capabilities are caps-aware, and `IpcTarget` is keyed-only with concrete projects/mesh result types.
- evolution: **an operator surface for skill candidates** (#981, #1063, #1064, #1114). Trajectory writers are serialized, `/rate` is scoped to the caller's session and reports the real outcome, dead `avg_rating` removed, and the stats-write ordering pinned.
- ts-ipc/CLI: **the Ink TUI surface was removed end to end, and the stream renderer split by family** (#1009, #1017, #1026, #1124). IpcTarget migration finished (`#1007`); `StreamView` handlers split per-case with all-or-none spinner injection. The one-shot `smartui` filter is built eagerly so flush typechecks, and the stream filter lives in its own module.
- web/install: **a half-upgraded gateway is detected and web roots reconciled** (#982, #973). Rendered search-result hrefs are restricted to http(s), and the socket sweep stops before drain.
- whatsapp: **docUpload payload consumed and baileys refreshed** (#980, #985, #994). Phantom doc-id probes dropped; baileys 7.0.2 with both AES shim patches regenerated, and CI exercises the crypto patches.
- fix-loop teaching: **the orchestrator envelope gained the fix-loop contract** (#1120, #1162). `fix-loop` is the shared contract with `issue-fix-loop`/`review-fix-loop` entries, a LOOP_BUDGET (`until-all-solved | fixed N`), smartui ask-before-start, and the resolved-issue-number identity rule; the envelope facts are pinned against their constants by ratchet.
- windows: **self-contained destination installs and clearer link-lock failures** (#926, #930, #907, #912). The destination install matches Unix (#743) parity, `install.ps1` is the one-command repo update, deploys pass the running daemon's image lock while keeping hardening grants, and the `cargo link` image-lock warning is documented, alongside the pipe-DACL pin log at bind time.
- core/ipc: **tool-health accounting and the turn watchdog corrected, and daemon connects relocated** (#893, #905, #912, #928). `KERVAN_DAEMON_SOCKET` relocates daemon connects; EPERM reads as alive in discovery, a missing liveness probe is load-bearing, and the fixed-socket meta is schema-guarded with docs anchors and smoke claims fixed.
- docs: **TEAMS merge-timing and wire-or-remove prose tightened** (#1135, #1144, #1146, #1149, #1153, #1154, #974, #1066). Sequence merges land per-agent immediately and per-agent merge is completed-only with the commit strategy; executor comments and module docs corrected; remaining env vars and the infra module covered; zh-CN mirrors gateway-routing, provider-dialect, and promise-guard paragraphs.
- deps/tooling: **serde_json and h2 security updates, minimatch bump, and CI test parallelism** (#899, #948, #949, #950, #951, #972). Telegram's unused `pdfkit` dropped; platform smoke deps cached, tests parallelised, and superseded PR runs cancelled.

### Security

- deps: **the WhatsApp gateway shipped a `ws` with a memory-exhaustion DoS** (GHSA-37g9-w4hg-h9qr, Dependabot alert 33). `@whiskeysockets/baileys` requires `ws: ^8.13.0`, and the lockfile had resolved that to the hoisted 8.21.3 while `gateways/web` brought its own 8.23.1 - two copies, and the one the WhatsApp gateway loaded was the vulnerable one, below the 8.23.0 patch. A new `overrides` floor of `^8.23.1` plus `npm update ws` dedupes them onto a single fixed copy (the nested entry is gone entirely), and the override is what keeps a later install from re-resolving under the patch. The advisory lets a peer flood a connection with Ping frames while refusing to read, forcing the automatic Pong replies to buffer until the process is OOM-killed - reachable in the WhatsApp gateway, which holds a long-lived WebSocket to WhatsApp.

### Upgrade notes

- Restart the daemon **and** the gateways: fresh installs seed `trust_gate.enabled: true` (#890), so a new `config.json` fails closed until workspaces are trusted; existing configs are untouched.
- No config migration is required; workspace and global config schemas are unchanged apart from the new `trust_gate.enabled` seeding on creation.

## [2026.12.0] — 2026-12-03

A release about **seeing what the daemon is doing** and **not claiming what it
did not do**: live session and health surfaces, telemetry, a crash report that
outlives the crash, and a wave of fixes where code, config or a green gate said
something the runtime did not honour.

### Added

- observability: live `sessionsList` and pre-handshake daemon health, so `kervan sessions`, `kervan diag` and `kervan status` answer while the daemon is busy and before a handshake (#776, #777); stuck-turn detection, the in-flight tool name in the payloads it was collected for, a web Live panel and a watchdog (#840, #844); runtime starvation measured instead of guessed — `lag p99`, `starved`, and a split between a slow tool and a stalled runtime (#845, #850, #854)
- observability: the previous process's crash is reported on the next boot, from a rotated artifact rather than the terminal that died with it (#807); crash-report writes, sanitization, scanning and rotation hardened (#834)
- telemetry: P2/P3 persistence with retention, an events RPC and the `kervan telemetry` CLI (#836)
- projects: `projectsRemove` unregisters a workspace without touching its directory, and the sidebar stops offering tabs it cannot open (#788)
- web: keyboard access and screen-reader support — one live region per tab, a real tab trap, `aria-busy` released before a card lands (#717); mobile-first breakpoint and measured auto-theme contrast (#719); one stable `renderTabBar` and a bounded transcript window (#721)
- engine: `model_routing.json` rules are read and realized spend is recorded into the budget RPC (#658)

### Changed

- logging: leveled, filterable output through `tracing` (#626), timestamped and correlated lifecycle lines (#775), detached daemon logs routed to a rotated state file (#841), and the remaining `eprintln!` calls swept over so a log line is never a bare write (#842)
- web: the graph visualizer and the mailbox panel moved into sibling bundles (#770), the retry control split out of the reconnect policy (#781), and the installer gained prune flags and retires stale gateways (#778)
- docs/agents: wire-or-remove becomes five ordered arms in [`docs/WIRE-OR-REMOVE.md`](docs/WIRE-OR-REMOVE.md), applied first-match-first: **delete** when nothing claims the capability, **leave it** when a reservation older than the PR, compiler-reachability and persisted config all hold, **port and delete** when the code is a second implementation of a job a live path already owns (the shape `622a1ffb` resolved for `engine/permission_gate/`), **retract and delete** when the claim is false (`50f62997` + `docs/FEATURES.md`, and the `mode: "Auto"` no-op now tracked as #681), otherwise **wire**. Reachable is no longer wired — `modelRoute` served constants for months — and a `#[cfg(test)]` caller, a call from another dead function or `#[allow(dead_code)]` do not count as one (#680)

### Fixed

- catalog: **the debounced exporter blocked a runtime thread**. Its `tokio::spawn`ed worker called `RwLock::blocking_read`, which panics inside a runtime, and `panic = "abort"` turned that panic into a process abort the first time a team agent saved a deliverable (#843). The snapshot getter is async now, a slow worker write can no longer clobber a newer snapshot (#851, #853), the worker's `JoinHandle` is owned so its death is visible instead of silent (#848, #853), and the data-version poller polls instead of spinning a core (#657)
- sessions: the retention pass the archive path never had (#805); the archive is pruned, state owners are serialized, and the dead team archiver is gone (#855)
- web gateway: post-handshake refusals are classified so a stale workspace stops retrying forever (#779) and a gone workspace is told apart from an outside-root one (#783, #784); a tab's history is replayed into the tab that asked for it (#736); a missing client module is named instead of killing rendering (#739); the daemon is asked whether the turn is running and a refused prompt is kept (#741); the cookie credential is one credential across entry, `/api/auth` and the WS upgrade (#733); sockets drain on SIGTERM (#793); the client bundle is gated against ReferenceErrors (#734); the auth probe hits a route that exists (#675)
- ts-ipc: `IpcClient` leaks and races, the `DaemonConnector` timeout, the TUI timer leak, and a prototype-key check (#752)
- gateways: WhatsApp, Telegram and Feishu media, tailing and subprocess handling hardened (#745, #753, #754)
- engine/team/core: abort, budget, sandbox, memory, compaction, telemetry, command-doc, MCP and net_guard defects (#749, #750, #751)
- installer: `install.sh` installs the Rust binaries at **0755** through `scripts/install-binary.sh` instead of `cp` + `chmod +x`. Under the desktop-default `umask 002` that pair left `~/.kervan/bin/kervan-core` group-writable, and `verifyCoreBinary` refuses a group-writable binary — so a fresh or upgraded install answered every `kervan skills` / `kervan trust` call with the misleading `Core binary not found at 'kervan-core'` even though the file was right there (#712). The CLI now reports the kept refusal instead of substituting that bare name, and the deploy recipe in `AGENTS.md` uses the same script (#712)
- installer: workspace files the repo no longer ships are pruned (#773), per-workspace `node_modules` are mirrored and the install is gated on import resolution (#743), and WhatsApp credentials, pid/log and the `/voice` model follow the state root (#705)
- cli: unknown bare subcommands are rejected before contacting the daemon (#835)
- tests: test panics and stdio no longer leak into operator state. The panic hook takes an injected root and a process role, log rotation no longer redirects stdio from a read path, and the test guard restores descriptors — so `cargo test --lib` reports **all** of its tests instead of going silent after ~595 of them, and `~/.kervan/crash` only holds real crashes (#847, #849, #852)

### Security & permissions

- mesh: Noise AEAD nonce desync prevented, revoked peers severed, and WireScrubber DLP enforced (#746)
- tools/permissions: skill-script policy, `EvolveTool`, `path_utils`, `glob_matches` and the consent gate hardened (#747, #748); the cross-node consent gate is wired and timed-out prompts are retired (#659); every unsupported permission mode is refused instead of silently substituted (#692); the unimplemented Auto mode is retracted instead of claimed (#691); CLI/TUI permission prompts are sanitized and the turn timeout applies (#685); authenticated web sessions are treated as private for command gating
- platform: POSIX-only checks are gated on Windows and mesh/IPC compatibility fixed, so Windows is **compiled** in CI (#829, #856) rather than only documented as native (#828)

### Tooling & CI

- `npm run verify-all` reports the `*.sh` gates as **skipped, not failed** without a POSIX shell (#832), and the CI gate is a signal again after four pre-existing failures (#822); actions are pinned, `shellcheck` runs, and the install is atomic (#688); release gates, the sandbox Dockerfile and the service units are hardened (#755, #756); the file-length caps are reconciled after the merged PR stack

### Upgrade notes

- Restart the daemon **and** the gateways: the catalog-exporter fix only takes effect in the new process. Gateways exit (or reconnect) when the daemon socket drops.
- After the restart, `kervan status` may report `Last crash: none on record` for the first time — earlier artifacts written by `cargo test` runs are gone, and the new hook labels a real crash with the process role (#847).
- No config migration is required; the workspace and global config schemas are unchanged.

## [2026.11.7] — 2026-11-21

### Changed (breaking)

- refactor(tools)!: `ProjectNoteTool` is removed. Project guidance is written through the instruction-file affordance the loader actually reads (`AGENTS.md`, `.kervan/KERVAN.md`, `KERVAN.md`), so a toolbelt or skill that still names `project_note` must drop it (#506); the same wave states the KERVAN.md precedence rule instead of pretending the file is always injected, and records that the local `BAOCLAW.md` notes now live in `AGENTS.md` (#550)

### Security & permissions

- permissions: approvals are bound to the session that asked for them, allow-always rules are derived server-side instead of accepted from the wire, glob metacharacters are refused in derived rules, and the shell-chaining guard now covers live allow rules — the policy the CLI reports is the policy that runs (closes #558). A compound command can no longer inherit an allowance granted for its first word, and the refusal is tested (`kervan-core/tests/permission_chaining_tests.rs`)
- trust/redaction: quoted and nested secrets are redacted on both the Rust and TypeScript surfaces (#485), and the bash child-env allowlist is operator-settable, hot-applied and no longer silent about what it dropped (#503)
- ipc: peer credentials are proven at startup instead of failing silently later, the handshake is bounded, client slots are capped, and peer-facing errors are fixed strings rather than formatted internals (#500); git RPCs run in the session workspace (#498)
- tools/sandbox: the dangerous-command blocklist is tokenized (no substring surprises, `--` and attached flags handled), the sandbox gets real namespace isolation, and the child-env allowlist is enforced before the prompt kill path (#499, #492)
- path containment: symlinked ancestors now fail closed and writes land atomically (#488), and artifact pointers resolve through the link the workspace owns (#504)
- web gateway: the auth token is redacted from startup logs, daemon error detail no longer reaches the browser, the workspace root a browser asks for is contained, and mutating RPC actions (`cronAdd`, `projectsNew`, `gitCommit`, …) are gated instead of proxied blindly (closes #555, #556, #557)
- telegram: sender allowlists, DM-gated privileged commands, and approvals bound to the prompt that requested them (#495)
- ts-ipc: assistant text, reasoning, tool names, tool results and history are sanitized at the render boundary through one shared implementation — OSC 52 clipboard writes, OSC 8 hyperlink forgery, CSI screen clears, DCS/APC and C0/C1 controls are stripped while newline and tab survive (closes #552); the exit-code, `--json` and stdin contracts hold on failure paths, a corrupt config no longer kills every command, and server-initiated frames are no longer dropped (closes #553, #554)
- mesh: handshake identity is bound to the peer, CAS deliverables are tenant-bound, inbound execution honours project scoping instead of trusting an omitted `project_slug`, peer connections carry an epoch so an older socket cannot tear down a newer session, dedup TTLs are honoured before the duplicate check, and consent approvals honour their own TTL (closes #567, #568, #569)
- mcp: unparsable replies and oversized SSE events surface as protocol errors instead of being reported as lost connections, streamable-http endpoints are pinned, the streaming body cap and URL origin check are enforced, and project-scope servers are gated (#565, #494)
- skills: activation envelopes are neutralized, bundle copies are bounded, and user-scope precedence is protected (#496)

### Engine & model

- a chunk carrying `finish_reason` is treated as terminal, so a truncated stream is no longer reported as a complete answer; a bare-stream EOF is detected the same way (closes #560)
- compaction accounting is corrected (the boundary it wrote is no longer immediately re-counted), and full instruction blocks are capped with dropped instructions made visible instead of disappearing (closes #560)
- stream ingestion is hardened and retry loops are bounded so a misbehaving provider cannot spin the turn loop

### Persistence & concurrency

- memory: fixed temp-file paths are gone and appends are fsync'd, so concurrent writers can no longer destroy `memory.jsonl` — proven by a test that runs separate processes against one file (closes #561)
- daemon: each session resolves its own `MemoryStore` through a registry instead of re-scoping one shared store, so one client's workspace switch no longer redirects every other session's memory (closes #571), and lazily-created stores pick up the configured decay settings
- session retention: orphan transcripts are archived, unparseable timestamps are no longer exempt forever, and the index is pruned (closes #562)
- transcript rollback no longer truncates another writer's appends, and unreadable lines are reported rather than dropped silently (closes #563)
- todo, spec engine, git workflows and templates harden their persistence and provenance (#543)

### Team, catalog, cron

- team: a wall-clock timeout keeps the finished agents' results and usage instead of reverting to the stale snapshot, a failed agent reports the budget it burned instead of zero, and a conflicted deliverable is written where the operator can find it (closes #566); cost budgets are enforced mid-run, the background-task escape is closed, and unisolated parallel teams warn (#497, #546)
- team worktree: cleanup refuses to remove a checkout with uncommitted changes or a branch with unmerged commits, and same-id residue is archived rather than force-deleted (the one remaining caller that bypasses this is tracked in #570)
- catalog: deliverable stream identity is derived once, event history is retained, corrupt-snapshot recovery is persistent, `LocalOnly` is scoped to federated search, and conflict sidecars stay out of orphan GC (#486, #544)
- cron: catch-up windows, a guarded job store and bounded fan-out (#489)

### CLI / TUI / gateways

- the stale BaoClaw splash is replaced by the Kervan mark and wordmark, with a test that proves it is wired rather than merely rendered (#549)
- one-shot runs keep the long turn timeout and drain stdout; interactive runs do not inherit it
- the web trust card completes the IPC handshake before sending `trust.add`, so granting trust from a browser is recorded and the dialog stops re-asking (#436)
- the web gateway accepts the common image MIME types while still rejecting SVG attachments

### Tooling, CI and release

- file-length ratchet: `--update` is one-way (it may only lower or remove) and the allowlist total is capped by a global budget that only moves through a recorded `--raise-budget … --reason`, so the loophole that re-opened #433 is closed (#433); the red 10-file baseline #509 reported was cleared by extracting inline unit tests into exempt integration suites rather than buying cap, and the ratchet now runs in pre-push as well as CI (closes #509)
- every allowlist entry now carries `{"max", "reason"}` with an issue reference: the 88 grandfathered plain numbers were migrated with their caps untouched (168,550 total unchanged), check mode counts any entry still on the old shape, and a self-test asserts the checked-in file carries none (#433)
- release: the tag job ships both `kervan-core` and `kervan-team` and creates the GitHub Release the docs upload to (closes #574); `release-sync-version.sh --check` compares every workspace lockfile entry and refuses a missing version instead of passing (closes #576)
- installer: launchers honour the install prefix instead of hardcoding `$HOME/.kervan`, and a systemd unit that points at another prefix is never rewritten (closes #575)
- gates: shell and PowerShell scripts are covered by lint/format gates, the ratchet counts lines the same way `wc -l` does, and the version-sync job plus eslint rules are restored (closes #577, #483)

### Dependencies

- `rusqlite` 0.42, `rand` 0.10 (task-id generation migrated to the new API), `mdns-sd` 0.21.7, plus the npm minor-and-patch group (#475–#479)

### Tests

- TypeScript suites 395 → 493 (terminal-escape sanitization, the CLI contract, config recovery, daemon client frames, gateway redaction)
- `cargo test --lib` 1,997 → 2,206 (permissions chaining, memory concurrency across processes, ratchet self-tests, mesh/mcp/team regressions)
- the file-length checker's own self-tests grew to 49 and now run in pre-push


## [2026.11.6] — 2026-11-17

### Added

- feat(cli): `kervan completion <bash|zsh|fish>` prints a completion script on stdout and exits 0, answers an unknown shell with usage on stderr and exit 2 (so `eval "$(kervan completion $SHELL)"` cannot silently eval nothing), and derives its word list from `ONE_SHOT_COMMANDS` — the same constant `kervan --help` renders — so all three scripts track the help table without three templates to edit; `docs/USAGE.md` documents the per-shell load lines and `install.sh` hints at them (closes #392)
- test: the two highest-churn untested files now have direct suites — `tui/ipc.test.ts` and the feishu gateway's chunk-send/consumer plumbing, plus a `gateways/web` server suite — the swallowed `permissionResponse` RPC and the fire-and-forget gateway `.catch(() => {})` sites log at warn/debug instead of vanishing, and socket-candidate discovery races probes with `Promise.any` instead of waiting `probeTimeoutMs` per candidate (closes #400)
- chore(ci): the file-length convention is enforced instead of aspirational — `scripts/check-file-length.mjs` reads a checked-in `scripts/file-length-allowlist.json` and fails CI when a file exceeds 300 lines unless it is allowlisted, so the allowlist can only shrink; the tracked `.baoclaw/backups` rename residue is deleted and the root scratch paths are gitignored (closes #401)

### Changed

- refactor(team): the team execution engine is decomposed — `execute_dag`, `execute_parallel`, `execute_sequence`, `maybe_persist_agent_artifact` and `call_api_with_fallback` now delegate to focused helpers, so a change to team semantics no longer touches three oversized functions at once (closes #396)
- refactor(engine): `query_loop`, `team_tool` and the tool-executor permission path are decomposed into peer modules — turn execution, background memory updates, one handler per team subaction, and an input schema built from a const structure — and the `lc_*` protocol handlers move out of `main.rs` into `ipc/` (closes #397)
- refactor(ts): `cli.ts` and `commandBridge.ts` finish their extraction (mesh, catalog and formatting modules), the mesh RPC payloads are typed in `protocol/payloads.ts` — deleting the ~37 `as any` casts they justified — and the `globalThis` log-level escape hatch becomes typed `setLogLevel`/`getLogLevel` in `logger.ts` (closes #398)
- harden(config): credential-bearing config structs implement a masked `Debug` instead of deriving it, so a stray `{:?}` or `dbg!` prints field names and a masked value rather than a plaintext `api_key`; a regression test formats each struct and asserts the key never appears (closes #399)
- fix(security): `ImageGenTool` downloads the provider-returned image URL through the shared `net_guard` guarded fetch (scheme check, host range, DNS pinning, per-hop redirect re-validation, 32 MiB cap) instead of a plain GET — the URL is remote-influenceable on proxy/relay providers and a read-only tool auto-runs in headless engines — and the API client's stderr diagnostics (endpoint URL, request shape) are now opt-in via `KERVAN_DEBUG`, with the OpenAI 400 dump logging roles and payload sizes instead of conversation content (closes #394)
- fix(security): guarded fetches stream the body under a running byte cap instead of materialising it — `Response::chunk()` aborts the moment the cap would be exceeded, an oversized `Content-Length` bails early, and the guarded client disables gzip/brotli/deflate so a decompression bomb cannot be inflated ahead of the counter; the dead, bypassable second SSRF implementation in `engine/security.rs` is removed (closes #408)

### Fixed

- fix(engine): the compaction summary actually reaches the model — the boundary message was dropped by both `tool_repair` and `api_builder`, so after every auto-compact only the `keep_recent` tail survived while the operator paid for the summarisation call; it now renders as a user turn in the built request, compaction and session-summary calls share the main call's timeout, and the session-memory summariser holds an in-flight slot so it can no longer bill one duplicate call per tool-loop iteration (closes #409)
- fix(team): the isolated-worktree path never destroys unmerged work — the DAG trailer no longer force-removes the worktree its own failure message calls "preserved for inspection", `cleanup_orphans` keeps branches carrying commits unreachable from any stable branch and dirty checkouts (failing closed when git cannot decide), a failed `commit_task` now fails the agent and preserves the worktree instead of completing an agent that did nothing, and a failed squash merge no longer runs `git reset --hard` in the operator's live checkout (closes #410)
- fix(mesh): a short frame no longer aborts the daemon — `total_len < 3` is rejected before the `total_len - 3` payload subtraction, which used to wrap, panic in `BytesMut::split_to`, and take the whole process down via `panic = "abort"` from an unauthenticated 7-byte pre-auth frame; a regression test pins `00 00 00 01 00 00 01` and its neighbours (closes #411)
- fix(mesh): inbound meta-tool execution is trust-tier gated at Director with a `remote_tool.executed` audit event on every attempt, tenant scoping is structural and fails closed for a first-encounter peer (empty project list instead of `["*"]`), ambiguous consent alias/prefix matches are refused with a deterministic error instead of resolving by `HashMap` order, and `kervan mesh pair` shows the pairing details and requires confirmation; an envelope arriving at a full inbox is refused with `accepted: false, reason: inbox_overflow` instead of acked-then-evicted (so the sender retries), dedup ids are TTL-purged before count eviction, `pending_consent` is TTL-pruned and capped, and tool attestation binds `executing_node_urn` to the verifying peer (closes #412, closes #413)
- fix(engine): failover counters count *consecutive* failures — `on_success()` clears `retry_count`/`server_error_count`, so three 5xx spread across a long query no longer take the exhausted branch and permanently downgrade the model or fatal a healthy query (an already-taken downgrade is kept, so it cannot ping-pong back); the budget-exhausted injection is flag-guarded like the 70 %/90 % warnings and `build_api_request` coalesces consecutive same-role messages; and the turn loop bails out when its event channel is closed instead of making billed calls and running file-mutating tools for a client that is gone (closes #414)
- fix(tools): a malformed `tool_use` input buffer fails loudly — the block is dropped with an error naming the tool and the parse failure instead of silently executing with `{}` — the result cap compares and truncates in the same unit (chars) instead of bytes-vs-chars, the truncation fallback returns a structured `{truncated, preview, total_chars}` envelope rather than a sliced JSON fragment, and `FileRead` cache hits stop re-reading the file to report a line count (closes #415)
- fix(bash): command output is read incrementally under a running cap and the child is killed the moment it is exceeded, so one `yes` can no longer OOM the daemon inside the 120 s timeout; the child is spawned as a process-group leader and abort/timeout kill the whole group, so `make`, `cargo test` and `a && b` descendants stop mutating the workspace once the engine reports the tool finished (Windows keeps the direct-PID backstop) (closes #416)
- fix(security): "always allow" on one file records exactly the scope the prompt showed — no more silently persisted parent-directory grant when approving `~/.ssh/authorized_keys` or `~/.aws/credentials`; widening to a directory now requires approving a directory — and the trust gate's canonical verdict carries the canonical path into `work_cwd` (and switch targets), closing the TOCTOU between the approved object and the executing cwd (closes #417)
- fix(catalog): a failed `git diff` is indeterminate and is never cached, so an `index.lock` or shallow clone can no longer pin a stale deliverable at `Fresh` for the daemon's lifetime; fixture run state is written atomically, and a torn file is quarantined as `.state.json.corrupt` with schedule fires skipped instead of re-firing every fixture from an empty map (closes #418)
- fix(daemon): `kervan shutdown` runs the same `startup::graceful_stop` as SIGTERM, so `registry.persist_all()` and `mcp_manager.shutdown_all()` are no longer skipped — in-flight turns and MCP children survive the documented RPC stop instead of being lost while the daemon reports a clean exit (closes #419)
- fix(config): load, reload and `config.set` share one `finalize_config`, so a profiles-only edit takes effect on reload instead of staying inert (or resetting the live model to the hardcoded default), `primary_profile` mutations persist a file consistent with the live state, legacy-key edits write through to the active profile, and a removed `permissions` block resets the permission context to the fail-safe default (closes #420)
- fix(gateways): the web gateway contains crashes — URL parsing on the upgrade and connection paths is guarded (400 + close) so a malformed `Host` header can no longer kill the process pre-auth, and `uncaughtException`/`unhandledRejection` handlers, error listeners on the server/wss/every ws/upgrade socket, a `clientError` handler and an explicit 20 MiB ws `maxPayload` are installed; `esc()` now escapes quotes, so attribute interpolation cannot break out of an HTML attribute (closes #421)
- fix(gateways): TS quick wins — the Telegram gateway unlinks its image temp file in a `finally` across every image handler, so a failed `sendPhoto` stops leaking temp PNGs; the web dashboard builds the image-modal `<img>` with `document.createElement` and the `src` property instead of `innerHTML` concatenation, which allowed attribute injection from a crafted URL; and `@types/node` is aligned with the gateways so the CLI/TUI typecheck against the Node surface they actually run on (closes #395)
- fix(cli): one-shot (`kervan -p`) reports failures honestly — a terminal error after emitted text now exits 1 with `success: false` and the text kept in `partial_response`, instead of exiting 0 with a bogus success — piped stdin resolves on stream end with an idle cutoff armed only once data flows, rather than 1.5 s after the first byte silently truncating large inputs — and permission requests require `--yes`, otherwise they are denied fail-closed with a stderr note instead of being auto-approved while `-y` was parsed and ignored (closes #422)
- fix(gateways): `/export` writes the transcript into a fresh `mkdtemp` directory with mode `0600` and removes the whole directory afterwards, instead of a per-second predictable, world-readable file dropped straight into `os.tmpdir()` that a co-resident user could pre-create or symlink (closes #423)
- fix(sessions): `clear_conversation` checks `has_active_submitter()` inside the registry call, atomic with the engine write lock, so a racing submit can no longer resurrect a cleared conversation and diverge it from its transcript; a short transcript write no longer leaves a newline-less tail that the next append glues onto and swallows two entries (open truncates back to the last newline, a failed append rolls back to its pre-write length); and terminal background tasks evict oldest-first past a 20-entry cap with the `taskList` projection dropping result payloads (closes #424)
- fix(tools): `NotebookEdit` takes the same `.kervan/backups` copy as `FileWrite`/`FileEdit` and writes through the atomic temp-file+rename helper, so a crash mid-write no longer leaves a truncated `.ipynb` with no copy — and the prompt documents the re-serialisation, since untouched cells are re-sorted and re-indented (closes #425)
- fix(ipc): `recv_message` caps NDJSON frames at 64 MiB through a shared bounded reader and returns `FrameTooLarge` (connection dropped with a log) instead of letting one runaway local peer grow the daemon heap until OOM (closes #426)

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
