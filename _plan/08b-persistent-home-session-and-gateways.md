# Plan 08B: Persistent Home Base Session & Gateway Routing

> **Target:** `baoclaw-core` (`startup.rs`, `main.rs`, `shared_client/mod.rs`), `ts-ipc/gateway/commandBridge.ts`, `gateways/telegram`, `gateways/whatsapp`, `gateways/web`  
> **Status:** Completed  
> **Prerequisites:** Plan 08A (Object Sessions & Sub-Agent Lifecycle Persistence)  
> **Hermetic Test Scope:** `cargo test --bin baoclaw-core startup` and `npm test`

---

## 1. Objective

1. Establish a **permanent, unique Home Session (`session_id: "home"`)** that serves as the user's personal Command HQ / Orchestrator Base.
2. Ensure the `home` session **never dies or unloads** when switching directories, maintaining a clean, high-level conversational context with zero compiler/linter log pollution.
3. Automatically route mobile and ambient chat gateways (**Telegram, WhatsApp, Feishu, Web**) to the `home` session by default, solving the "mobile user has no working directory" architectural gap.
4. Supply the Home Agent with an **Orchestrator System Prompt** containing project fleet awareness and natural-language dispatch guidance.
5. Provide cross-surface navigation commands (`/home`, `/back`) in CLI and gateways for frictionless switching between local project workspaces and the Command HQ.

---

## 2. Deliverables & Changes

### 2.1 Home Session Bootstrap (`baoclaw-core/src/startup.rs` & `main.rs`)

1. On daemon startup, bootstrap or resume the permanent `home` session:
   - `session_id`: `"home"`
   - `cwd`: User home directory (`~`) or daemon base directory (`~/.baoclaw`)
   - `session_type`: `SessionType::Home`
   - Files: `~/.baoclaw/sessions/home.json` and `home.memory.md`.
2. Register `home` session in `SessionRegistry` as persistent (never evicted on idle timeout or client disconnect).

### 2.2 Orchestrator System Prompt (`baoclaw-core/src/startup.rs`)

Inject high-level Orchestrator guidance when `session_id == "home"`:

```markdown
# Engineering Director & Orchestrator Mode (Home HQ)

You are operating from the user's central Home Base. You oversee all registered projects.

- Your role is strategic planning, cross-project triage, and dispatching tasks/teams to projects.
- Keep your direct conversation clean, synthesized, and executive-ready.
- Never dump massive raw compiler outputs or linter traces into Home; dispatch sub-agents or teams to project workspaces and summarize results back here.
```

### 2.3 Mobile & Gateway Default Routing (`ts-ipc/gateway/commandBridge.ts` & gateways)

1. In `GatewayCommandBridge` and gateway adapters (`telegram`, `whatsapp`, `feishu`, `web`):
   - When a gateway connection establishes without an explicit cwd-bound session tag, default to `session_id: "home"`.
   - The user chatting from Telegram or WhatsApp immediately talks to their global Home Agent.
2. In `baoclaw-web`:
   - Add HQ view pointing to `home` session alongside individual project tabs.

### 2.4 Navigation Commands (`/home`, `/back`)

1. Register `/home` in CLI and `GatewayCommandBridge`:
   - Connects or switches client view to the `home` session.
   - Remembers the previous project session in client context (`last_project_session`).
2. Register `/back`:
   - Switches client back to the previous project session.

---

## 3. Hermetic Tests

1. `test_home_session_bootstrap`: Asserts `startup.rs` initializes `home` session with `SessionType::Home` and persists to `home.json`.
2. `test_home_session_survives_project_switch`: Verifies switching projects does not drop or evict the `home` session instance from memory.
3. `test_orchestrator_prompt_injected_only_in_home`: Asserts `session_id: "home"` receives Orchestrator prompt fragment, while project sessions do not.
4. `test_gateway_defaults_to_home_session`: In `ts-ipc/gateway/commandBridge.test.ts`, verifies that gateway without explicit tag resolves to `"home"`.

---

## 4. Verification Gate

```bash
cargo check --manifest-path baoclaw-core/Cargo.toml
cargo clippy --manifest-path baoclaw-core/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path baoclaw-core/Cargo.toml --bin baoclaw-core
cargo test --manifest-path baoclaw-core/Cargo.toml --lib
npm run typecheck
npm test
```

### Verification Results:

- `cargo check`: 0 errors
- `cargo clippy`: 0 warnings
- `cargo test --bin baoclaw-core`: 11 passed, 0 failed
- `cargo test --lib`: 1150 passed, 0 failed
- `npm run typecheck`: 0 errors across all workspaces
- `npm test`: all test suites passed across all workspaces
- `npm run check -w baoclaw-web`: passed (typecheck + check:js)

### Diff Review & Hardening Log:

1. **Home Directory Pollution Prevention (`main.rs`):** Ensured connecting to or switching to `home` does not register `~` in `ProjectRegistry`, keeping `/projects list` strictly scoped to actual project repositories.
2. **Resilient Project Prefix Matching (`projects.rs`):** Extended `scm_projects_switch` fallback logic so that `/back` with a full session ID (e.g., `{hash}-main`), path, or hash prefix resolves to the correct registered project.
3. **Web Gateway Integration (`server.ts`, `app.js`):**
   - Added pinned `🏠 Home HQ` navigation entry to sidebar.
   - Connected `__home__` tab requests via `session=home` WebSocket query parameter.
   - Formatted Home HQ CWD indicator as `🏠 Home Base (~)` with clean document title and tab label.
4. **Clean Code & Borrow Fixes (`main.rs`):** Resolved variable move in `switch_shared_client` using `!is_target_home` flag.
