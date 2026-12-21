# AGENTS.md

Guidance for coding agents working in this repository.

Kervan is a personal coding-agent monorepo: a Rust daemon and CLI (`kervan-core`, `kervan-team`) plus TypeScript surfaces sharing one npm workspace root (`ts-ipc` = CLI + shared IPC library; `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, `gateways/web`; `ui` = shared SolidJS frontend). Upstream lineage and MIT attribution are recorded in the root `LICENSE` and `ATTRIBUTION.md`.

---

## 1. Monorepo Structure

- `kervan-core/` — Core Rust daemon and binaries:
  - `src/engine/` — Agent query loop (`query_loop.rs`), team DAG orchestration (`team/`), asset catalog (`catalog/`), cognitive memory store (`memory/`).
  - `src/mesh/` — Distributed Fleet Mesh: sovereign Ed25519 identity, Noise XX transport (`snow`), length-delimited framing, LAN discovery (`mdns-sd`/UDP multicast), event bus bridge, multi-stream router (meta-tool dispatch, distributed abort, federated search), remote proxy tools.
  - `src/permissions/` — Tool permission gates, auto-allow rules, operator Consent Gate (`distributed_gate.rs`).
  - `src/tools/` — Builtin tools (`builtins/`), executor, registry, and `trait_def.rs` (`Tool`, `ToolContext`, `ExecutionLocality`).
  - `src/ipc/` — Unix domain socket JSON-RPC router (`router.rs`), event broadcasting (`events.rs`).
  - `src/config.rs` — Strongly typed configuration schema and the 5-tier hierarchical loader (`load_hierarchical_config`).
  - `src/startup.rs` & `src/shared_client/` — Bin-crate items for daemon initialization, launch flags, and shared client helpers.
- `ts-ipc/` — TypeScript shared IPC client library (`kervan-ipc`), CLI (`cli.ts`) and Gateway SDK (`gateway/commandBridge.ts`).
- `gateways/` — Chat surface gateways (`telegram/`, `feishu/`, `whatsapp/`, `web/`) connecting to the daemon over `$XDG_RUNTIME_DIR/kervan.sock`.
- `ui/` — Shared frontend package (`kervan-ui`, SolidJS + Vite + strict TypeScript + Vitest): `src/protocol/generated.ts` comes from `kervan-web` via `ts-rs` (regenerate with `cargo run -p kervan-web --example export_ui_types`), `src/transport/` owns the `Transport` seam and `WebSocketTransport`, `src/vendor/` the CSP-safe vendored loader, `src/styles/` the migrated theme tokens/switcher. Drift is caught by `kervan-web/tests/ui_wire_types.rs`; `npm run build:ui` emits and CSP-checks static assets.
- `kervan-desktop/` — Tauri v2 desktop shell (#1240): loads the shared `ui/dist` bundle and bridges it to `kervan-core` over direct UDS/named-pipe IPC (discovery via `kervan_web::discovery`, transport via `kervan_core::platform::ipc`). Least privilege: `build.rs` allowlists only the four `daemon_*` commands and `capabilities/default.json` grants no permissions. `ui/src/transport/createTransport.ts` selects `TauriTransport` in the desktop webview and `WebSocketTransport` in browsers.
- `docs/` — Canonical technical documentation (`INTERNALS.md`, `CONFIGURATION.md`, `TEAMS.md`, etc.; `README.zh-CN.md` mirrors).
- Instruction files, in load order: `~/.kervan/AGENTS.md` (user-level global layer, state-root resolved) → `AGENTS.md` (tracked) → `.kervan/KERVAN.md` (tracked, project notes) → `KERVAN.md` (gitignored, machine-local operator notes). All four are inlined for every agent under one shared byte budget (later files win conflicts), so put durable shared rules here, machine-specific paths, schedules, or credentials-adjacent notes in `KERVAN.md`, and cross-project personal defaults in `~/.kervan/AGENTS.md`.
- `.kervan/skills/` — Domain skills, loaded on demand via `Skill(skill: "<name>")`. `Skill(skill: "__list__")` is the single source of truth for the runtime catalog: check it before improvising a multi-stage workflow. There is no generated human-readable catalog — a script used to write one into `$KERVAN_HOME/workspace/KERVAN.md`, but no loader ever inlined that file (#551), so it was removed.

---

## 2. Commands & Toolchain

Debian 13 (trixie), x86_64, Rust **1.100.0** (pinned by the root `rust-toolchain.toml`; CI passes the same version to `dtolnay/rust-toolchain` — bumping the compiler is a commit that changes both, so "green locally" and "green in CI" are the same gate), Bun 1.3+, Node 24 / npm 11, plus `bash` and `jq` for the `*.sh` gates (not on stock macOS).

- **Rust format, lint & check** (from the repo root since #1229):
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
  - `cargo check --workspace --all-targets --all-features`
  - The root workspace owns `Cargo.lock`, `[profile.release]` and shared lints; `.cargo/config.toml` keeps build output in `kervan-core/target/`. A member-only command (`--manifest-path kervan-core/Cargo.toml`) skips `kervan-web` and must not be used as a gate.
- **Rust tests**:
  - Whole workspace: `cargo test --workspace`
  - Library tests: `cargo test -p kervan-core --lib`
  - Bin crate tests: `cargo test -p kervan-core --bin kervan-core`
  - Integration tests: `cargo test -p kervan-core --test <test_name>` (e.g. `mesh_federated_search_tests`)
- **TypeScript checks & tests**:
  - Typecheck: `npm run typecheck` (from repo root)
  - Tests: `npm run test` (from repo root, runs Node/tsx test suites across all workspaces; `ui` runs Vitest)
  - UI build + CSP check: `npm run build:ui` (Vite output must keep `script-src 'self'` with no inline scripts)
  - Wire-type regeneration: `npm run generate:ui-types` (writes `ui/src/protocol/generated.ts`; the `kervan-web` drift test fails if it is stale)
  - Prettier: `npx prettier --check <paths>` / `npx prettier --write <paths>`
- **Team DAG runner** (`kervan-team`; `validate`/`dot` are offline, `run` needs the daemon):
  - `kervan-team validate <dag.json>` — cycles, unsatisfied dependencies, schema drift; prints the execution plan.
  - `kervan-team run <dag.json | "task">` — execute the DAG (falls back to offline).
  - `kervan-team dot <dag.json>` — Graphviz rendering of the graph.
- **Pre-commit gate**:
  - `lint-staged` runs automatically on `git commit`, executing Prettier, ESLint, `tsc`, `cargo clippy`, `cargo check`, `rustfmt`, and `shellcheck` on staged files.
  - `npm run verify-all` runs the CI gates that work offline — including `shellcheck` over every tracked script (`scripts/check-shell.mjs`) and the `node --test scripts/*.test.mjs` tooling self-tests; only the secret scan and the workspace-link guard stay CI-only. Run it before pushing, not only the pre-commit hook.
  - The `*.sh` gates are bash-driven, and `check-shell.mjs` needs the `shellcheck` linter on top. For the two runners a missing prerequisite on a host (Windows native often has neither) is a **skip with the reason**, never a failure: `run-sh.mjs` names the absent bash, `check-shell.mjs` the absent linter (#826). CI passes `--require` to both runners and sets `KERVAN_REQUIRE_POSIX_SHELL=1` for the tooling self-tests (the runner honours that too), so a missing prerequisite fails there instead — a green CI must never mean "the gate ran nothing". The pre-commit hook is the exception: `lint-staged` runs `shellcheck` directly on a staged `*.sh`, so committing one without the linter fails.
- **Pre-push gate** (`.husky/pre-push`): the file-length ratchet plus the `scripts/*.test.mjs` tooling self-tests on every push, the `kervan-ipc` suite when the push touches TS/JS, and `cargo test` when it touches Rust.
  - It has to stay passable on a Windows checkout, where a running daemon and no bash are both normal. A case whose seam does not exist on the host reports a **skip with the reason** instead of reading host state: `ts-ipc/socketTestSupport.ts` skips the daemon probe on win32, which dials the machine-global `\\.\pipe\kervan-kervan.sock` that no temp dir relocates, and the `*.sh` self-tests skip as in #826. CI remains the authority, so a local green is evidence, never the gate.
- **Deploy to live daemon**:
  - `cargo build --release --locked -p kervan-core -p kervan-web` (from the repo root; all three shipped binaries). Since #1235 the Rust `kervan-web` is the web gateway's runtime, replacing the retired Node/TS server; since the #1239 cutover it serves the built `ui/dist` SolidJS bundle (resolved via `KERVAN_UI_DIST`, repo `ui/dist`, or state-root `web/ui` — run `npm run build:ui` first), and the legacy `gateways/web/public/` tree is deleted.
  - `bash scripts/install-binary.sh kervan-core/target/release/<bin> ~/.kervan/bin/<bin>` for `kervan-core`, `kervan-team` and `kervan-web`. Never a bare `cp`: under `umask 002` it lands 0775, and `verifyCoreBinary` refuses a group-writable binary, so every `kervan skills` / `kervan trust` call dies. Installing `kervan-web` here also retires the old `~/.local/bin/kervan-web` tsx launcher, so the two surfaces cannot both claim the name (#1255).
  - Restart daemon **and gateways** (gateways exit when the daemon socket drops). For the web unit, verify SIGTERM drains cleanly with the steps in `deploy/systemd/README.md` (#808).

---

## 3. Architecture & Modification Invariants

### A. IPC Protocol Parity (Strict)

Every RPC method added to `kervan-core/src/ipc/router.rs` (`ClientMethod` enum) MUST be registered across TypeScript:

1. `ts-ipc/protocol.ts` — in `ALL_IPC_METHODS` array.
2. `ts-ipc/protocol/methods.ts` — in `IpcMethodMap` with typed params and return schemas.
3. `ts-ipc/protocol/payloads.ts` — exported TypeScript interfaces.
4. `ts-ipc/protocol.test.ts` — asserts bidirectional set parity against the `#[serde(rename)]` methods parsed from `router.rs`, with parser-sanity lower bounds instead of absolute count pins (mirrors `kervan-core/tests/ipc_schema_parity.rs`).

### B. Tool Development Contract

- **Lookup Tool Concurrency**: Tools performing read-only queries or lookups MUST override:
  ```rust
  fn is_read_only(&self, _input: &Value) -> bool { true }
  fn is_concurrency_safe(&self, _input: &Value) -> bool { true }
  ```
  If authors omit the overrides, the tool defaults to a mutating action that requires operator approval. Headless engines (sub-agents, cron, teams) fail closed on that ask.
- **Locality Preservation**: Tools taking `ToolContext` must propagate execution locality (`ExecutionLocality::Local` vs `Remote { node_urn, node_alias, owner_pubkey_hex }`).
- **Cognitive Teachings**: Provide comprehensive `prompt(&self)` explaining latency, parameter boundaries, and remote locality to guide LLM tool use. The orchestrator envelope facts (snippet caps, rate limits, refusal behavior) are pinned against their constants by the ratchet in `kervan-core/src/tools/builtins/prompt_teaching_tests.rs` (#1103) — a constant change updates the teaching in the same commit.
- **Metaprogramming Ban**: No dynamic code evaluation or runtime code generation.

### C. Security & Data Protection Invariants

- **Private Key Seclusion**: Sovereign Ed25519 identity secret keys are annotated with `#[serde(skip_serializing)]`, masked in `Debug`, and strictly forbidden from entering LLM context, prompt templates, tool schemas, or telemetry logs.
- **Wire & Search DLP**: Outbound content sent over the wire or returned in search snippets must pass through `ExtractionGuard` / `WireScrubber` (`[REDACTED_SECRET]`).
- **Tenant Boundaries**: Remote peer requests for deliverables or search records must strictly verify `peer.allows_project(&project)`. Untrusted peers or unlisted projects fail closed.
- **Worktree Containment**: Remote task execution is strictly confined to designated git worktrees via `assert_worktree_containment`. Directory traversal (`../`) is blocked.
- **Config Isolation**: Workspace configs (`<cwd>/.kervan/config.json`) cannot alter credentials, permissions, or mesh trust tiers. Global `~/.kervan/config.json` is the sole authority.
- **Default Write Boundary**: the write boundary is the workspace cwd plus the roots seeded into `GrantedWriteDirs` at startup: the state root (`brand_home::home_opt()`) and the OS temp dir (`std::env::temp_dir()`, resolved platform-agnostically). Never use a `/tmp` literal or a `brand_home` resolver for temp: temp is a permission grant, not state (#1082). `permissions.allow_temp_scratch_writes` (default `true`, global-only) gates the temp seed; `false` restores the cwd + state-root boundary. Team sub-agents, background tasks, and cron/wake follow-ups inherit the kit's headless permission bridge (`teams.tool_permissions`, #1087).
- **State-Root Resolution**: `kervan_core::brand_home` is the only place that answers "where does kervan keep its per-user state?" Never call `std::env::var("HOME")` inline, join a hardcoded `.kervan` onto a home dir, or fall back to `/tmp/.kervan` or `./.kervan` (#669). Shapes: `home_opt()` for callers that can express "no root", `state_dir(name)` for directory stores, `state_path(file)` for constructors that force a `PathBuf` (empty sentinel: read nothing, write fails), `user_home_opt()` for guards and `~` expansion, which mean the operator's real home rather than the relocated state root. There is no eager `PathBuf` variant on purpose (it could only invent a fallback), and nothing may `join` onto a `state_path` sentinel. Tests that mutate `KERVAN_HOME`/`HOME`/`USERPROFILE` take `brand_home::test_env::HomeEnv`: one crate-wide lock, save/install/restore on drop.

### D. Concurrency & Async I/O

- Disk persistence (`MemoryStore`, `CatalogStore`, `SessionPersistence`, `TranscriptWriter`) uses non-blocking async operations (`tokio::fs`, `tokio::task::spawn_blocking`, atomic rename).
- Mutex locks must be scoped tightly and **never held across await points or blocking file I/O**.

### E. Gateway SDK & Slash Commands

- Slash commands are centralized in `ts-ipc/gateway/commandBridge.ts` (`CANONICAL_COMMAND_REGISTRY`). Add new commands there to ensure uniform behavior across CLI, Telegram, WhatsApp, Feishu, and Web surfaces.

---

## 4. Conventions & Testing

- **Merge Gate**: no PR merges without an independent adversarial review by an agent that did not author it — the reviewer reads to refute, not to approve, and reports findings as `file:line` + severity + repro. A blocking finding is fixed inside the same PR and re-reviewed; the author never self-approves.
- **Wire-or-remove**: decide per claim—not per file—where a claim is any doc, config key, `ClientMethod`, gateway surface, tool `prompt()`, or test asserting a capability. Apply the five arms in [`docs/WIRE-OR-REMOVE.md`](docs/WIRE-OR-REMOVE.md) in order; the first matching arm wins, and **wire is the fallback only when arms 1–4 do not apply**: (1) **delete** when nothing outside the code claims the capability and no live path needs it; (2) **leave it** only when a reservation older than this PR, compiler reachability, and breakage of user-persisted configuration all hold; (3) **port and delete** when the claim is real but this is a second implementation of a job a live sibling path already serves; (4) **retract and delete** when the claim is false, including constant-returning stubs and success-returning no-ops; (5) **wire** a real, merely unfinished claim through a real entry point. Do not invent an artificial consumer or preserve a test-only pin merely to dodge the decision, and do not use compensating hacks or `#[allow(dead_code)]`. Reachable is not wired: a handler returning constants, a `#[cfg(test)]` caller, or a call from another dead function does not count; wiring requires a test that fails if the wire is cut. Record one arm per claim in the commit message, why the earlier arms do not hold, and the code-side grep proving whether anything serves the claim.
- **Documentation Parity**: Behavior changes must ship with documentation updates (`docs/INTERNALS.md`, `docs/README.zh-CN.md`, and relevant `.kervan/skills/`) in the same commit.
- **Attribution Discipline**: Repo artifacts (docs, code comments, commit messages) must not name third-party projects as inspiration sources. Describe the mechanism instead. Credits live only in `ATTRIBUTION.md`.
- **Hermetic Tests**: Tests must use `_in` / `with_`-injected path seams (tempdirs) and never touch real `~/.kervan`. Test modules go at the END of the file. Regression tests accompany every bug fix.
- **Bin vs Lib Seam**: `startup.rs` and `shared_client/` are part of the **bin** crate: library items they require must be `pub` (not `pub(crate)`).
- **Lock Poison**: Release builds use `panic = "abort"`, so poisoning is unreachable there. In unwind/test builds, `.unwrap()` remains correct only for invariants (e.g. crypto state), where a poisoned lock signals unrecoverable corruption. For non-invariant locks prefer `lock().unwrap_or_else(|e| e.into_inner())` so one panicked thread cannot take down the daemon, and scope the guard tightly (never across `.await` or blocking I/O). Bare lock-unwraps in prod code are enforced by `scripts/check-lock-poisoning.mjs` (verify-all and CI); documented crypto-state exemptions live in that script's `EXEMPT_FILES`.
- **File Length Target**: Target `<= 200` lines; maximum `300` lines with architectural justification. Split files when approaching the limit.

---

## 5. PR-Review Automation (`kervan-team` DAG)

PR review here runs as a DAG: parallel root reviewers → `decision_maker` → `executor`, driven by the `kervan-team` CLI (§2). DAG mechanics, dependency semantics, wave scheduling, and `validate` output are documented in `docs/TEAMS.md`; do not re-derive them.

The DAG payloads are **operator-local, not repo content**: `kervan-core/tests/fixtures/.gitignore` ignores `pr_review_*.json` as "local session artifacts, not test fixtures", and the cron drivers under `~/.kervan/cron/` plus their crontab entry are machine state. Concrete payloads, repo targets, and the schedule therefore live in this machine's gitignored `KERVAN.md` (§1); everything needed to re-create them must be derivable from this section. What is repo law is the shape they must satisfy:

- **Mandatory fields.** Top level: `id`, `task`, `created_at` — everything else (`name`, `mode`, `status`, `agents[]`, `budget`, `shared_state`, `total_tokens`, `total_cost_usd`) is defaulted. Per agent: `id`, `name`, `prompt` mandatory; `status` and `dependencies[]` defaulted. A missing mandatory field fails loudly — `Invalid DAG JSON: missing field` plus the field name — so `kervan-team validate` before a run is the cheap schema-drift guard. It also rejects cycles and unsatisfied dependencies.
- **Decision convention** (`decision_maker`, AND semantics — one objection blocks): merge only when no root reviewer returns `BLOCKING`; one `BLOCKING` ⇒ `REQUEST_CHANGES`, nits only ⇒ `APPROVE_WITH_NITS` (comment, no merge), all clean ⇒ `APPROVE` + merge. The verdict is machine-readable: `VERDICT` / `TEAM_APPROVED` / `JULES_AUTHORED` / `ACTION` (`MERGE` | `PING_JULES` | `COMMENT_ONLY` | `LEAVE_HUMAN`) / `NITS` / `BLOCKING`.
- **Executor discipline.** No merge without `TEAM_APPROVED=true`; merge with `gh pr merge <n> --squash --delete-branch`; on a conflict or stale base force nothing — degrade to `LEAVE_HUMAN`. `@jules` feedback starts with `@jules` and every item carries `file:line` plus the fix. A cron verdict is not a substitute for the independent adversarial review in §4.

---

## 6. Gotchas & Edge Cases

- A workflow file GitHub cannot parse yields a `failure` run with **0 jobs**. The usual cause is a repeated YAML mapping key, e.g. two `with:` blocks under one step. The check name falls back to the file path, so `gh pr checks` answers "no checks reported" rather than naming the error. Prettier parses YAML happily; `scripts/ci-workflow.test.mjs` is the guard (its duplicate-key scanner is pinned by self-tests of the shape that broke run 46605361262), and `scripts/ci-gates.test.mjs` fails when the `toolchain:` inputs drift from `rust-toolchain.toml` or when a gate can pass without running (#822).
- Recording through `&QueryLoopConfig` needs interior mutability (`Mutex` + manual `Clone`).
- One-shot CLI auto-allows permission asks; the user's live daemon may have Bash wildcard rules — isolate with a temp `XDG_RUNTIME_DIR` + `HOME`.
- Piped stdin to `ts-ipc/cli.ts` is a one-shot prompt, not a REPL (use `script -qec` for PTY tests).
- npm 11 blocks lifecycle scripts. `allowScripts` in the root `package.json` is hand-written (the CLI cannot approve workspaces); `patch-package` needs `cwd=workspaceRoot` + relative `--patch-dir`.
- Never log or print `~/.kervan/config.json` contents (plaintext `api_key`, `telegram.token`). Memory content passes `validate_memory_content` at the store write path — keep it that way.
- Long-term memory (`memory.jsonl`) is single-writer: the daemon's shared `MemoryStore` serves prompt fragments, `MemoryTool`, `MemorySearch`, and IPC. Restart the daemon after hand-editing the file while it runs.
- **Line endings are LF everywhere — in the repository and in the working tree** (`.gitattributes`: `* text=auto eol=lf`, #873). Git for Windows ships `core.autocrlf=true`, and without this rule a Windows checkout held CRLF copies while CI held LF, so any test that reads a source file back and asserts on its bytes passed in CI and failed locally (the web suite's `public/` assertions and the vendored-bundle sha256 were exactly that). Fix the checkout, not the assertion: no `\r?\n` normalization in the test, no `--end-of-line crlf` for Prettier, and `git checkout-index --all --force` re-materializes a tree that already drifted.
