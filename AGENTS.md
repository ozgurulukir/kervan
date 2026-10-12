# AGENTS.md

Guidance for coding agents working in this repository.

BaoClaw is a personal-fork coding-agent monorepo: a Rust daemon and CLI (`baoclaw-core`, `bao-team`) plus TypeScript surfaces sharing one npm workspace root (`ts-ipc` = CLI/TUI + shared IPC library; `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, `gateways/web`). Forked from [baohx/BaoClaw](https://github.com/baohx/BaoClaw) (MIT — see root `LICENSE` and `ATTRIBUTION.md`).

---

## 1. Monorepo Structure

- `baoclaw-core/` — Core Rust daemon and binaries:
  - `src/engine/` — Agent query loop (`query_loop.rs`), team DAG orchestration (`team/`), asset catalog (`catalog/`), cognitive memory store (`memory/`).
  - `src/mesh/` — Distributed Fleet Mesh: sovereign Ed25519 identity, Noise XX transport (`snow`), length-delimited framing, LAN discovery (`mdns-sd`/UDP multicast), event bus bridge, content-addressed storage (`cas.rs`), federated omni-search (`search.rs`), agent mailbox, remote proxy tools.
  - `src/permissions/` — Tool permission gates, auto-allow rules, operator Consent Gate (`distributed_gate.rs`).
  - `src/tools/` — Builtin tools (`builtins/`), executor, registry, and `trait_def.rs` (`Tool`, `ToolContext`, `ExecutionLocality`).
  - `src/ipc/` — Unix domain socket JSON-RPC router (`router.rs`), event broadcasting (`events.rs`).
  - `src/config/` — Strongly typed configuration schema (`schema.rs`), 5-tier hierarchical scoping (`hierarchy.rs`).
  - `src/startup.rs` & `src/shared_client/` — Bin-crate items for daemon initialization, launch flags, and shared client helpers.
- `ts-ipc/` — TypeScript shared IPC client library (`baoclaw-ipc`), CLI (`cli.ts`), TUI, and Gateway SDK (`gateway/commandBridge.ts`).
- `gateways/` — Chat surface gateways (`telegram/`, `feishu/`, `whatsapp/`, `web/`) connecting to the daemon over `$XDG_RUNTIME_DIR/baoclaw.sock`.
- `docs/` — Canonical technical documentation (`INTERNALS.md`, `CONFIGURATION.md`, `TEAMS.md`, etc.; `README.zh-CN.md` mirrors).
- `.baoclaw/skills/` — Domain skills loaded by the agent (e.g. `fleet-mesh`).

---

## 2. Commands & Toolchain

Debian 13 (trixie), x86_64, Rust 1.97+, Bun 1.3+, Node 24 / npm 11.

- **Rust format, lint & check**:
  - `cargo fmt --check` (inside `baoclaw-core/`)
  - `cargo clippy --all-targets --all-features -- -D warnings` (inside `baoclaw-core/`)
  - `cargo check --all-targets --all-features` (inside `baoclaw-core/`)
- **Rust tests**:
  - Library tests: `cargo test --lib` (inside `baoclaw-core/`)
  - Bin crate tests: `cargo test --bin baoclaw-core` (inside `baoclaw-core/`)
  - Integration tests: `cargo test --test <test_name>` (inside `baoclaw-core/`, e.g. `mesh_cas_and_search_tests`)
- **TypeScript checks & tests**:
  - Typecheck: `npm run typecheck` (from repo root)
  - Tests: `npm run test` (from repo root, runs Node/tsx test suites across all workspaces)
  - Prettier: `npx prettier --check <paths>` / `npx prettier --write <paths>`
- **Pre-commit gate**:
  - `lint-staged` runs automatically on `git commit`, executing Prettier, ESLint, `tsc`, `cargo clippy`, `cargo check`, and `rustfmt` on staged files.
- **Deploy to live daemon**:
  - `cargo build --release` (inside `baoclaw-core/`)
  - `cp target/release/baoclaw-core target/release/bao-team ~/.baoclaw/bin/`
  - Restart daemon **and gateways** (gateways exit when the daemon socket drops).

---

## 3. Architecture & Modification Invariants

### A. IPC Protocol Parity (Strict)

Every RPC method added to `baoclaw-core/src/ipc/router.rs` (`ClientMethod` enum) MUST be registered across TypeScript:

1. `ts-ipc/protocol.ts` — in `ALL_IPC_METHODS` array.
2. `ts-ipc/protocol/methods.ts` — in `IpcMethodMap` with typed params and return schemas.
3. `ts-ipc/protocol/payloads.ts` — exported TypeScript interfaces.
4. `ts-ipc/protocol.test.ts` — asserts exact method count parity (regex checks against `router.rs`).

### B. Tool Development Contract

- **Lookup Tool Concurrency**: Tools performing read-only queries or lookups MUST override:
  ```rust
  fn is_read_only(&self, _input: &Value) -> bool { true }
  fn is_concurrency_safe(&self, _input: &Value) -> bool { true }
  ```
  If omitted, tools default to mutating actions requiring operator approval, causing headless engines (sub-agents, cron, teams) to fail closed.
- **Locality Preservation**: Tools taking `ToolContext` must propagate execution locality (`ExecutionLocality::Local` vs `Remote { node_urn, node_alias, owner_pubkey_hex }`).
- **Cognitive Teachings**: Provide comprehensive `prompt(&self)` explaining latency, parameter boundaries, and remote locality to guide LLM tool use.
- **Metaprogramming Ban**: No dynamic code evaluation or runtime code generation.

### C. Security & Data Protection Invariants

- **Private Key Seclusion**: Sovereign Ed25519 identity secret keys are annotated with `#[serde(skip_serializing)]`, masked in `Debug`, and strictly forbidden from entering LLM context, prompt templates, tool schemas, or telemetry logs.
- **Wire & Search DLP**: Outbound content sent over the wire or returned in search snippets must pass through `ExtractionGuard` / `WireScrubber` (`[REDACTED_SECRET]`).
- **Tenant Boundaries**: Remote peer requests for deliverables or search records must strictly verify `peer.allows_project(&project)`. Untrusted peers or unlisted projects fail closed.
- **Content-Addressed Storage (CAS)**: Files streamed over Stream `0x06` must stage in temporary `.tmp-<uuid>` files and atomically commit to `.baoclaw/cache/cas/<sha256>` only after a full rolling SHA-256 match. Mismatches must delete the staging file fail-closed on `Drop`.
- **Worktree Containment**: Remote task execution is strictly confined to designated git worktrees via `assert_worktree_containment`. Directory traversal (`../`) is blocked.
- **Config Isolation**: Workspace configs (`<cwd>/.baoclaw/config.json`) cannot alter credentials, permissions, or mesh trust tiers. Global `~/.baoclaw/config.json` is the sole authority.

### D. Concurrency & Async I/O

- Disk persistence (`MemoryStore`, `CatalogStore`, `SessionPersistence`, `TranscriptWriter`) uses non-blocking async operations (`tokio::fs`, `tokio::task::spawn_blocking`, atomic rename).
- Mutex locks must be scoped tightly and **never held across await points or blocking file I/O**.

### E. Gateway SDK & Slash Commands

- Slash commands are centralized in `ts-ipc/gateway/commandBridge.ts` (`CANONICAL_COMMAND_REGISTRY`). Add new commands there to ensure uniform behavior across CLI, TUI, Telegram, WhatsApp, Feishu, and Web surfaces.

---

## 4. Conventions & Testing

- **Wire-or-remove**: Connect dead-but-useful code, delete the rest. No compensating hacks, no `#[allow(dead_code)]`.
- **Documentation Parity**: Behavior changes must ship with documentation updates (`docs/INTERNALS.md`, `docs/README.zh-CN.md`, and relevant `.baoclaw/skills/`) in the same commit.
- **Attribution Discipline**: Repo artifacts (docs, code comments, commit messages) must not name third-party projects as inspiration sources — describe the mechanism. Credits live only in `ATTRIBUTION.md`.
- **Hermetic Tests**: Tests must use `_in` / `with_`-injected path seams (tempdirs) and never touch real `~/.baoclaw`. Test modules go at the END of the file. Regression tests accompany every bug fix.
- **Bin vs Lib Seam**: `startup.rs` and `shared_client/` are part of the **bin** crate: library items they require must be `pub` (not `pub(crate)`).
- **File Length Target**: Target `<= 200` lines; maximum `300` lines with architectural justification. Split files when approaching the limit.

---

## 5. Gotchas & Edge Cases

- Recording through `&QueryLoopConfig` needs interior mutability (`Mutex` + manual `Clone`).
- One-shot CLI auto-allows permission asks; the user's live daemon may have Bash wildcard rules — isolate with a temp `XDG_RUNTIME_DIR` + `HOME`.
- Piped stdin to `ts-ipc/cli.ts` is a one-shot prompt, not a REPL (use `script -qec` for PTY tests).
- npm 11 blocks lifecycle scripts: `allowScripts` in the root `package.json` is hand-written (the CLI cannot approve workspaces); `patch-package` needs `cwd=workspaceRoot` + relative `--patch-dir`.
- Never log or print `~/.baoclaw/config.json` contents (plaintext `api_key`, `telegram.token`). Memory content passes `validate_memory_content` at the store write path — keep it that way.
- Long-term memory (`memory.jsonl`) is single-writer: the daemon's shared `MemoryStore` serves prompt fragments, `MemoryTool`, `MemorySearch`, and IPC. Hand-editing while the daemon runs requires a restart.
