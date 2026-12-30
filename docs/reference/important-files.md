# Important Files

[Home](../../README.md) > [reference](./README.md) > **Important Files**

## Contents

- [Rust core (`kervan-core/`)](#rust-core-kervan-core)
- [TypeScript IPC SDK (`ts-ipc/`, package `kervan-ipc`)](#typescript-ipc-sdk-ts-ipc-package-kervan-ipc)
- [Gateways (`gateways/`)](#gateways-gateways)
- [Repo root](#repo-root)
- [Deployment & scripts](#deployment--scripts)
- [Docs](#docs)
- [User state at runtime (not in the repo)](#user-state-at-runtime-not-in-the-repo)
- [See also](#see-also)

> Extracted from the root README — see [README.md](../../README.md) for the project overview.

A quick annotated tour of the repository, grouped by area. Verify paths locally if the tree has moved on.

---

## Rust core (`kervan-core/`)

- **kervan-core/src/main.rs** — daemon entry point: a short startup sequence plus connection handshake and session lifecycle cleanup.
- **kervan-core/src/trust_gate.rs** — workspace trust gate wrappers over `engine::trust`: daemon-startup gate (`enforce_workspace_trust`) and per-connection client gate returning the structured `ClientTrustVerdict`, with the hermetic regression suite.
- **kervan-core/src/startup.rs** — startup phases: CLI options, socket bind + announce (Linux `$XDG_RUNTIME_DIR/kervan.sock`, flat; macOS `/tmp/kervan-sockets/kervan.sock`, Windows `%TEMP%/kervan-sockets/kervan.sock`), config/API client, engine tools, prompts/memory, shared state assembly, the shared headless-session runner plus cron scheduler, the event-driven wake system (event bridges + optional webhook listener), accept loop.
- **kervan-core/src/shared_client/** — the shared-session RPC loop decomposed into domain submodules (`spec.rs`, `session.rs`, `system.rs`, `permissions.rs`, `tasks.rs`, `git.rs`, `history.rs`, `mesh.rs`, `projects.rs`, `telemetry.rs`, `template.rs`, `catalog.rs`, `tools.rs`, `cron.rs`, `wake.rs`, `team.rs`, `mcp.rs`, `memory.rs`) with one named `scm_*` handler per `ClientMethod`.
- **kervan-core/src/infra/** — leaf infrastructure shared by the engine and tools: `sandbox_config.rs` (sandbox backend knobs the shell tool resolves through `engine/sandbox/`), `file_cache.rs` (content-addressed read cache), `tool_result_store.rs` (bounded tool-result storage consumed by `tools/executor/result.rs` and `tools/trait_def.rs`).
- **kervan-core/src/ipc/router.rs** — JSON-RPC method parsing and dispatch of incoming IPC requests.
- **kervan-core/src/tools/executor/** — dispatch split into focused modules: `permission.rs` (`execute_tool_with_permission` pipeline: validate → permission check → allow/deny/ask), `dispatch.rs`, `lookup.rs`, `grants.rs`, `ask.rs`, `direct.rs`, `result.rs`.
- **kervan-core/src/permissions/manager.rs** — `ToolPermissionContext`, permission rules, and knobs (`auto_allow_channels`, `ask_timeout_secs`, `persist_grants`).
- **kervan-core/src/engine/** — the query engine: `query_engine.rs` + `query_loop.rs` (agent loop), `memory/store.rs` (async global long-term memory at `~/.kervan/memory.jsonl`), `catalog/` (central asset index, dynamic deliverable naming & provenance engine at `.kervan/catalog.jsonl`), `transcript.rs` (async session transcripts), `session_persistence.rs` (async state snapshots), `cron.rs` (scheduled jobs persisted to `~/.kervan/cron.json`), `trust/` (workspace trust registry + startup gate, `trust_gate.enabled: true` on fresh installs and preserved on existing configs — canonical git-toplevel keyed registry in the global config), and `wake.rs`/`wake_terminal.rs`/`wake_webhook.rs` (event-driven wake subscriptions at `~/.kervan/wake.json`, the shared terminal-status publication helper, and an opt-in authenticated webhook listener).

## TypeScript IPC SDK (`ts-ipc/`, package `kervan-ipc`)

- **ts-ipc/cli.ts** & **ts-ipc/cli/** — interactive CLI client for the daemon with modular command registry (`cli/commands/`, `cli/registry.ts`).
- **ts-ipc/protocol/** — strongly-typed JSON-RPC 2.0 contract (`methods.ts`, `payloads.ts`, `base.ts`).
- **ts-ipc/gateway/** — unified Gateway SDK (`commandBridge.ts`, `permissionBridge.ts`, `sessionManager.ts`, `formatters/`) shared by all surfaces.
- **ts-ipc/client.ts** — `IpcClient`: NDJSON JSON-RPC over the Unix domain socket.
- **ts-ipc/controlChannel.ts** — second connection used for abort and permission decisions.
- **ts-ipc/daemon.ts** — socket discovery conventions across Linux/macOS/Windows.
- **ts-ipc/socketTestSupport.ts** — the platform seams the socket suites share: `unixSocketTest()`, which reports a case as skipped with a reason where the host cannot `listen()` on AF_UNIX paths, and `withSocketRoots()`, which pins `KERVAN_SOCKET_DIR` (and `XDG_RUNTIME_DIR` on Linux) at a temp dir so a probe never dials the real rendezvous of the host; `fixedSocketRelocationUnavailable()` names the one platform with no such seam — win32 dials the machine-global `\\.\pipe\kervan-kervan.sock`.
- **ts-ipc/logger.ts** — logging with redaction and rotation.

## Gateways (`gateways/`)

- **gateways/telegram/** — Telegram gateway (`kervan-telegram`) backed by Gateway SDK; `src/gateway.ts` is the entry.
- **gateways/feishu/** — Feishu/Lark gateway (`kervan-feishu`) backed by Gateway SDK; `src/gateway.ts` is the entry. Depends on `lark-cli`; see its own README.
- **gateways/whatsapp/** — WhatsApp gateway (`kervan-whatsapp`) backed by Gateway SDK; `src/gateway.ts` is the entry. Uses patch-package for crypto patches (see `patches/`).
- **kervan-web/** — Rust Axum web gateway (`kervan-web`, Cargo workspace member). Serves the built `ui/dist` SolidJS bundle (`static_serve.rs`: `KERVAN_UI_DIST`, repo `ui/dist`, state-root `web/ui`), WebSocket gateway (`ws_gateway.rs`, `ws_conn.rs`, `ws_event_loop.rs`, `ws_reject.rs`, `rejection_log.rs`), live data/form channels (`data_path.rs`, `data_channel.rs`, `data_watch.rs`, `form_channel.rs`), and daemon discovery (`discovery.rs`).
- **kervan-desktop/** — Tauri v2 desktop shell (`kervan-desktop`, #1240). Embeds `ui/dist` and bridges directly to `kervan-core` over UDS/named-pipe IPC (`src/bridge.rs`, using `kervan_web::discovery` only at compile time — no `kervan-web` service required). System tray (`src/tray.rs`), persisted window state (`src/window_state.rs`), least-privilege allowlisted commands (`build.rs`, `capabilities/default.json`), and Kervan emblem icons (`icons/`).
- **gateways/web/** — Legacy launcher (`kervan-web.sh`) and `src/export.test.ts`; the Node/TS server was retired in #1235 and the legacy `public/` bundle was retired in the #1239 SolidJS cutover.
- **ui/** — Shared frontend package (`kervan-ui`, SolidJS + Vite + strict TypeScript + Vitest, #1236) for WebUI and Desktop. `src/protocol/generated.ts` is generated from `kervan-web` wire structs by `ts-rs` (`npm run generate:ui-types`) and checked for drift by `kervan-web/tests/ui_wire_types.rs`; `src/transport/` holds the `Transport` seam, `WebSocketTransport`, and `TauriTransport`; `src/vendor/` loads same-origin vendored bundles under `script-src 'self'`; `src/components/Icons.tsx` provides unified 1.5px-stroke SVG icons; `src/styles/` holds layered CSS and theme tokens/switcher; `src/panels/` holds right-side split panels and modals; `src/chat/smartuiSegments.ts` renders inline SmartUI cards inside chat messages; `src/smartui/` holds the typed SmartUI renderer. `npm run build:ui` builds and runs `ui/scripts/check-csp.mjs`.

## Repo root

- **Cargo.toml** — virtual workspace root for `kervan-core`, `kervan-web`, and `kervan-desktop`;
  owns the shared release profile, lint policy and `--workspace` gate family.
- **Cargo.lock** — the only Rust lockfile, pins both workspace crates; the
  version-sync script stamps it so `--locked` gates stay green (#1229, #1254).
- **package.json** — single npm workspaces root for all TS packages; its `verify-all` script delegates to `scripts/verify-all.mjs` (#1359).
- **package-lock.json** — the only Node lockfile.
- **tsconfig.base.json** — shared strict TypeScript config.
- **.gitattributes** — `* text=auto eol=lf`: one canonical line ending in the repository _and_ in every working tree (#873). Git for Windows defaults to `core.autocrlf=true`, so a Windows checkout used to hold CRLF copies of every text file while CI held LF — and the web suite reads its `public/` sources back (an `indexOf("... \n ...")`, the sha256 per vendored bundle in `vendorManifest.test.ts`), so the same commit was red locally and green in CI. It is also what lets `npx prettier --check .` pass on Windows, where the local workaround used to be `--end-of-line crlf`.
- **install.sh** — installs Kervan to `~/.kervan` as a mini workspace root, and prunes installed workspace files the repo no longer ships (`pruned stale …` lines) so a deleted module cannot linger and satisfy an import (#773). Accepts `--force-deps`, `--dry-run` and `--no-prune`; unknown flags are rejected (#778).
- **install.ps1** — Windows equivalent of `install.sh`: builds `kervan-core`, `kervan-team`, and `kervan-web`, installs workspace deps (`npm ci`) and CLI bundle, deploys the TS surfaces with their dependency trees into a **self-contained destination** under `%USERPROFILE%\.kervan` (mirroring `install.sh`'s destination tree — the launchers run only from there, so the clone is needed to build and re-install, not to run), copies binaries and bundled skills, creates `.cmd` launchers in `%USERPROFILE%\.kervan\bin` on User `PATH`, and optionally delegates `-InstallService` to `deploy/windows/install.ps1` (default `-Mode Auto` registers a non-elevated per-user Scheduled Task on interactive desktops).
- **Makefile** — common build/dev tasks.
- **lint-staged.config.js** + **.husky/** — pre-commit gates: prettier, eslint, per-package `tsc` (a staged `ts`/`tsx` file routes to `npm run typecheck -w <package>`, and to the whole tree when it matches no listed package, sits outside the repo, or is a `ts-ipc` file the gateways typecheck against), and `cargo clippy -D warnings` for the Rust core, which already type-checks the crate, so the `cargo check` that used to follow it is gone (#1356 — it stays in `npm run check`, `verify-all` and CI). **.husky/pre-push** runs once per push, and only for what the push touches: the file-length ratchet always, the `scripts/*.test.mjs` tooling self-tests when the push touches a file those suites assert on (`TOOLING_PATTERN`: `scripts/`, `.husky/`, `.github/`, `deploy/`, `ui/src/`, the WhatsApp crypto-patch helper, any `*.rs`/`*.sh`/`*.ps1`, the manifests, `Makefile`, `rust-toolchain.toml`, `.nvmrc`, `CONTRIBUTING.md`, `lint-staged.config.js`), the `kervan-ipc` suite when TS/JS changed, and the Rust suite when Rust changed — via `cargo nextest run` when `cargo-nextest` is installed, with its own `--doc` step (nextest cannot run doctests), else `cargo test` — one fixed command string per step, with the pushed refs and paths only ever compared, never interpolated (#473). The changed paths come from `git diff -z --no-renames` read NUL-delimited, and a diff that cannot answer sets every flag rather than silently skipping the Rust tail (#1356 review).

## Deployment & scripts

- **deploy/** — systemd, launchd, and Windows service units, plus `Dockerfile.sandbox` (Node 24 image).
- **scripts/build-sandbox.sh** — builds the sandbox image/artifacts.
- **scripts/install-binary.sh** — the one binary-install path (`install.sh` and the manual deploy recipe both call it): staged copy, `chmod 0755`, `.prev` backup, rename.
- **scripts/install-ts-deps.sh** — installs the destination's Node dependencies: the hoisted `node_modules` **and** each workspace's own tree (npm does not hoist everything — e.g. the gateways' `@types`/`undici-types` and web's `jsdom` live under their own `node_modules`), then fails the install if a launcher entry cannot resolve a package it imports (#743).
- **scripts/install-workspace-pkg.sh** — installs one workspace package into `$KERVAN_HOME` and prunes everything outside the resulting install set: it builds that set while copying, then removes each remaining file under the package (`node_modules` and `dist` excepted) and prints `pruned stale <pkg>/<path>` per removal (#773). `--dry-run` prints the same line with a `(dry run)` suffix and removes nothing; `--no-prune` counts would-be removals instead (#778).
- **scripts/install-flags.sh** — sourced (not executed) by `install.sh`: parses the three flags, exports the prune-mode env vars, and creates the temporary counts side-channel; sourcing is what lets the values land in the installer's own shell (#778).
- **scripts/install-prune.mjs** — removes retired installer-created gateway directories (a non-known name whose `package.json` `name` starts with `kervan-`) and prints the final `Prune totals` banner from the side-channel file (#778).
- **scripts/check-shell.mjs** — shellcheck over every _tracked_ `*.sh` (not just the staged ones), anchored at the work-tree root so the caller's cwd cannot make it scan nothing. Without the linter it prints `shellcheck: skipped — not installed` and exits 0; CI passes `--require` so a missing linter is an error there (#822, #826).
- **scripts/run-sh.mjs** — runs a tracked `*.sh` through the host's bash (`[--require] [--] <script.sh> [args…]`), propagating its exit code and reporting a killed checker as 128+signal. Without bash it prints the skip reason and exits 0 — exit 1 under `--require` or `KERVAN_REQUIRE_POSIX_SHELL=1`. `verify-all` uses it instead of spelling `bash …` (#826).
- **scripts/posix-shell.mjs** — the one bash probe: `posixShell()` (cached, never throws) and `skipWithoutShell()`, which reports a case as skipped with `NO_SHELL` instead of running it. Only the ambient probe is strict under `KERVAN_REQUIRE_POSIX_SHELL=1`; `.only` is wrapped like `test`, `.skip`/`.todo` are forwarded untouched (#826).
- **scripts/verify-all.mjs** / **scripts/verify-all.test.mjs** — the runner behind `npm run verify-all`: on POSIX the static gates (including `cargo fmt`, `npm run check` and `build:ui`) run in a bounded parallel pool, then `npm test` and `cargo test --workspace --locked` run alone and in order in a later sequential wave so the timing-bearing Rust suite never overlaps the TS tests or the static gates; each POSIX child leads its own process group (`detached: true`) and forwarded SIGINT/SIGTERM signals `-child.pid` so npm/npx grandchildren die with their parent (#1374). On Windows it keeps the original sequential chain with `shell: true` only for fixed-literal `npm`/`npx` commands and direct `child.kill` forwarding (#1359). The suite pins the gate table, the wave plan, exit-code propagation, signal forwarding and the win32 path.
- **scripts/ci-gates.test.mjs** / **scripts/ci-workflow.test.mjs** / **scripts/workflow-files.mjs** — the offline CI guards and the workflow text they share: a duplicate YAML mapping key GitHub refuses to load, a `toolchain:` pin that drifted from `rust-toolchain.toml`, an npm script that spells `bash …`, a CI run of a shell runner without `--require`, or a self-test step that dropped `KERVAN_REQUIRE_POSIX_SHELL=1` (#822, #826). `ci-gates.test.mjs` also reads `scripts/verify-all.mjs` to assert that every offline gate stays declared and spawned. Two sibling suites test the hooks themselves, which no other suite can see: **scripts/pre-push-hook.test.mjs** runs the real `.husky/pre-push` in a fixture git repo against argv-logging `node`/`npm`/`cargo` shims, and **scripts/lint-staged-config.test.mjs** pins the pre-commit typecheck routing and the `cargo clippy`-without-`cargo check` pair (#1356).
- **scripts/check-installed-imports.mjs** — the install-time gate that script ends with: for each launcher entry it resolves every bare import from the entry's own directory, naming `entry: cannot resolve '<pkg>'` instead of letting the operator hit `ERR_MODULE_NOT_FOUND` on first launch (#743).

## Docs

- **docs/** — the documentation set (CONFIGURATION, FEATURES, USAGE, PERMISSIONS, RELEASE, OPERATIONS_RUNBOOK, and more).

## User state at runtime (not in the repo)

- **~/.kervan/** — per-user daemon state: `config.json`, `sessions/`, memories (`memory.jsonl`), catalog (`catalog.jsonl`), user-level instructions (`AGENTS.md`, optional), `evolution/`, `telemetry.db`, `cross_session.db` (search index, backfilled from `sessions/` snapshots at daemon startup), `cron.json`, and `wake.json`.

---

## See also

- [Engine internals](../internals/README.md)
- [Permission system](../permissions/README.md)

Previous: [Wire-or-Remove Policy](../policies/wire-or-remove.md) | [Index](./README.md) | Next: [Mesh CAS — Interim-State Channels (PR #128 fold-in)](mesh-cas-interim-state.md)
