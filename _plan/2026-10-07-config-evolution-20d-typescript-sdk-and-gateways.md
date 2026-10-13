# Plan 20D: TypeScript Unified Config SDK & Gateway Consolidation

> **Scope**: Eliminate duplicate configuration loaders across all TypeScript surfaces by establishing a Single Source of Truth (SSOT) in `baoclaw-ipc/config`. Centralize schema types, file reading, atomic writing, model profile normalization, API key resolution, and secret masking into `ts-ipc/config.ts`. Refactor `cli.ts`, `tui/index.tsx`, `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, and `gateways/web` to consume this shared SDK.  
> **Target Date**: 2026-10-07  
> **Status**: Completed  
> **Depends on**: Plan 20B (Config Schema Typing & Operational Knobs)  
> **Blocks**: Plan 21 (Fleet-Wide Hybrid Semantic Deliverable Search)

---

## 1. Executive Summary

Across the TypeScript surfaces in the BaoClaw monorepo (`ts-ipc`, `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, `gateways/web`), configuration loading has fragmented:

1. **Six Duplicated Loaders**:
   Every gateway and CLI tool implements its own `fs.readFileSync(path.join(os.homedir(), ".baoclaw", "config.json"))`.
2. **Divergent Error Handling & Schemas**:
   - `telegram/src/config.ts` reads `raw?.telegram ?? {}`.
   - `feishu/src/gateway.ts` reads `raw?.feishu?.allowedChatIds`.
   - `whatsapp/src/config.ts` maintains its own 124-line `loadWhatsAppConfig()` loader with a private `DEFAULTS` table.
   - `web/src/server.ts` reads `cfg.web?.token || cfg.extra?.web?.token`.
   - `cli.ts` has multiple distinct ad-hoc loaders (`hasApiKey()`, model display, `/config`).
   - `tui/index.tsx` implements its own profile resolution loop.
3. **Inconsistent Secret Masking & File Permissions**:
   Some tools use `securePrivateFile()`, others ignore file permissions. Some mask API keys, others print or omit them.

Plan 20D consolidates all TypeScript configuration operations into a single shared module: `baoclaw-ipc/config`.

---

## 2. Goals and Non-goals

### Goals

1. **Single Source of Truth (SSOT)**:
   - Export canonical TypeScript config types and functions from `ts-ipc/config.ts` (re-exported via `baoclaw-ipc`).
2. **Standardized Operations**:
   - `loadConfig(customPath?)`: Load and validate `~/.baoclaw/config.json`, normalize model profiles, populate defaults, enforce `0600` permissions.
   - `saveConfig(config, customPath?)`: Write via atomic `.tmp` file and rename with `0600` permissions.
   - `resolveApiKey(config, profileName?)`: Unified credential lookup matching the Rust core's resolution rules.
   - `maskSecretValues(config)`: Deep traversal redacting tokens, passwords, and API keys.
3. **Gateway Consolidation**:
   - Refactor `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, `gateways/web`, `cli.ts`, and `tui/index.tsx` to consume `loadConfig()`.

### Non-goals

- Modifying Rust core files (strictly scoped to `ts-ipc` and `gateways/`).
- Changing gateway-specific business logic or IM protocol implementations.

---

## 3. Touch Surface & Semantic Grouping

```text
ts-ipc/
├── config.ts                       # NEW: Canonical TypeScript config loader, writer & types
├── config.test.ts                  # NEW: Unit tests for loadConfig, saveConfig, resolveApiKey
├── index.ts                        # Re-export config module from baoclaw-ipc
├── cli.ts                          # Refactor hasApiKey and /config commands to use shared config
└── tui/index.tsx                   # Refactor model profile resolution to use shared config

gateways/
├── telegram/src/config.ts          # Delegate file I/O to baoclaw-ipc/config
├── feishu/src/gateway.ts           # Delegate file I/O to baoclaw-ipc/config
├── whatsapp/src/config.ts          # Delegate file I/O to baoclaw-ipc/config
└── web/src/server.ts               # Delegate token/host/port extraction to baoclaw-ipc/config
```

---

## 4. Architecture & Data Flow

```text
                ~/.baoclaw/config.json
                          │
                          ▼
             ┌─────────────────────────┐
             │   baoclaw-ipc/config    │
             │  • loadConfig()         │
             │  • saveConfig()         │
             │  • resolveApiKey()      │
             │  • maskSecretValues()   │
             └────────────┬────────────┘
                          │
       ┌──────────────┬───┴──────────┬──────────────┐
       ▼              ▼              ▼              ▼
   [CLI / TUI]   [Telegram]      [Feishu]      [WhatsApp & Web]
   (Identical schema, error handling, permissions & secret masking)
```

---

## 5. Step-by-Step Implementation Tasks

### Phase 1: Shared Config Module in `ts-ipc`

- [x] Create `ts-ipc/config.ts`:
  - Define interfaces: `BaoClawConfig`, `ModelProfile`, `TelegramConfig`, `FeishuConfig`, `WhatsAppConfig`, `WebConfig`, `WakeConfig`, `TeamsConfig`, `CatalogConfig`, `NetworkConfig`, `SearchConfig`, `ImageConfig`.
  - Implement `configPath(customPath?: string): string`.
  - Implement `loadConfig(customPath?: string): BaoClawConfig`.
  - Implement `saveConfig(config: BaoClawConfig, customPath?: string): void`.
  - Implement `resolveApiKey(config: BaoClawConfig, profileName?: string): string | null`.
  - Implement `maskSecretValues(config: any): any`.
- [x] Export `config` from `ts-ipc/index.ts` and `ts-ipc/package.json`.
- [x] Author `ts-ipc/config.test.ts` with tests for:
  - Missing file returns defaults.
  - Profile normalization.
  - Secret masking.
  - Atomic writing with `0600` permissions.

### Phase 2: Refactoring CLI & TUI

- [x] In `ts-ipc/cli.ts`:
  - Refactor `hasApiKey()` to call `resolveApiKey(loadConfig())`.
  - Refactor model inspection, `activeModel`, and `/config` to consume `loadConfig()`.
- [x] In `ts-ipc/tui/index.tsx`:
  - Replace manual JSON parse with `loadConfig()`.

### Phase 3: Refactoring Gateways

- [x] In `gateways/telegram/src/config.ts`:
  - Delegate `loadConfig().telegram`.
  - Update `gateways/telegram/src/handlers.ts` to use `loadConfig()`.
- [x] In `gateways/feishu/src/gateway.ts`:
  - Delegate `loadAllowedChatIds()` to `loadConfig().feishu`.
- [x] In `gateways/whatsapp/src/config.ts`:
  - Delegate `loadWhatsAppConfig()` to `loadConfig().whatsapp`.
- [x] In `gateways/web/src/server.ts`:
  - Use `loadConfig().web` for token, host, and port defaults.

### Phase 4: Verification

- [x] Run `npm run typecheck` across all workspaces.
- [x] Run `npm run test` across all workspaces.

---

## 6. Acceptance Criteria

1. **Given** any gateway or CLI tool, **when** reading `config.json`, **then** all components use `baoclaw-ipc/config` and obtain identical values for model profiles, tokens, and allowlists.
2. **Given** a new or missing `config.json`, **when** any gateway starts, **then** `loadConfig()` returns consistent default objects without unhandled exception crashes.
3. **Given** `saveConfig()` is invoked, **when** inspecting the file on disk, **then** file permissions are strictly `0600` on Unix systems and atomic replacement guarantees no truncated file states.

---

## 7. Rollout and Rollback

- **Rollout**: Internal refactor within TypeScript workspaces. Zero change to external IPC contracts.
- **Rollback**: Revert individual gateway files to their prior standalone loaders.

---

## 8. Definition of Done

- `ts-ipc/config.ts` implemented and covered by unit tests.
- All 4 gateways and CLI/TUI refactored to use the shared config SDK.
- `npm run typecheck` and `npm run test` pass with zero errors.

## Re-baseline (2026-10-11, commits after 8289271)

- **Export**: `ts-ipc/package.json` exports lack `./config`; add it (or re-export from `index.ts`).
- **Loaders to consolidate**: telegram `src/config.ts`, feishu `gateway.ts` (`loadAllowedChatIds`), whatsapp `src/config.ts` (DEFAULTS, `validateE164`), web `server.ts` (`loadExpectedToken`), `cli.ts` (several sites incl. `hasApiKey`), `tui/index.tsx`.
- **BAOCLAW_HOME inconsistency**: web loader and launchers honor `BAOCLAW_HOME`; the other loaders use `os.homedir()/.baoclaw`, and Rust uses `HOME`/`USERPROFILE` only. The SDK `configPath()` and Rust `config_path()` must agree; fix or document.
- **Re-read before refactor**: web (`streamOwnership.ts`, `dataChannel.ts`, SmartUI) and telegram (`streamOwnership.ts`, `BAOCLAW_TG_THINKING`) changed recently.
- **Schema**: include the `wake` section and `teams.tool_permissions`; reuse wake types in `gateway/types.ts`.
- **Precedence**: env `BAOCLAW_WEB_TOKEN` > config `web.token`; keep it.
- **Tests**: check the changed `npm run test` wiring in `ts-ipc/package.json` and add SDK loader tests there.

### Implementation Log (re-baseline)

| Date       | Change                                                                                                                                                                                      | Done | Notes                                                  |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---- | ------------------------------------------------------ |
| 2026-10-11 | Re-baselined against post-Plan-20 commits                                                                                                                                                   | Yes  | See section above                                      |
| 2026-10-11 | Implement Plan 20D: canonical SDK in `ts-ipc/config.ts`, unit tests, package exports, and refactor CLI, TUI, Telegram, Feishu, WhatsApp, Web gateways                                       | Yes  | All 6 workspaces typecheck and all test suites passing |
| 2026-10-11 | Review & audit: collision-safe atomic saveConfig tmp files, WhatsApp constructor path parity, unified CLI system maskSecretValues, documentation updates in CONFIGURATION.md & INTERNALS.md | Yes  | Zero regressions; full hermetic test suites pass       |
