# Rebrand Scope Audit — baoclaw → kervan (pre-ADR inventory)

Date: 2026-10-26 · Base: `origin/master` (842b935) · Read-only audit; this file is the only artifact.

Decision context: clean-break rebrand to **kervan**, no backward-compat layer (private project, single user).
This document inventories where the current brand lives so the kervan ADR can size the change.

All repo numbers come from `git grep` against the branch HEAD (tracked files only), i.e. generated
artifacts (`Cargo.lock`, `package-lock.json`, `target/`, `node_modules/`, `.baoclaw/worktrees/`) are
excluded from counts and noted as "regenerates" instead. The exact command is printed next to each table.

## 1. Executive count table

Pattern sweeps (raw):

| Pattern                         | Command                                        | Files | Occurrences            |
| ------------------------------- | ---------------------------------------------- | ----- | ---------------------- |
| `baoclaw` (ci)                  | `git grep -ci baoclaw HEAD`                    | 449   | 5,363                  |
| `bao[-_]team\|bao[-_]core`      | `git grep -oE "bao[-_]team\|bao[-_]core" HEAD` | 53    | 416                    |
| `urn:baoclaw`                   | `git grep -o "urn:baoclaw" HEAD`               | 103   | 648                    |
| `BAOCLAW_[A-Z_]+`               | `git grep -oE "\bBAOCLAW_[A-Z_]+\b" HEAD`      | —     | 31 distinct names (§2) |
| `BaoClaw-personal\|ozgurulukir` | `git grep -ilE ... HEAD`                       | 22    | mostly historical docs |

Classification (every `baoclaw`-matching file classified once; occurrence counts are case-insensitive
line-hits summed per class via `git grep -ci baoclaw HEAD`):

| Class                               | Files | Occurrences | Notes                                                                                                                                      |
| ----------------------------------- | ----- | ----------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| CODE (PROTOCOL+CONFIG+COSMETIC)     | 301   | 2,632       | core/src 165 f / 1,402 occ · core/tests 48 f / 658 occ · ts-ipc 35 f / 221 occ · gateways 53 f / 262 occ · install/start/scripts remainder |
| — of which CODE-PROTOCOL            | ~15   | ~60         | identity-bearing sites enumerated in §3                                                                                                    |
| — of which CODE-CONFIG              | ~25   | ~200        | all `BAOCLAW_*` env reads (§2), `~/.baoclaw` path defaults, socket name, bin lookups, unit files                                           |
| — rest CODE-COSMETIC                | ~280  | ~2,370      | log prefixes, comments, teaching prompts, and **~30 test files pinning `urn:baoclaw:` literals** (must change with the namespace)          |
| DOCS-LIVING                         | 26    | 530         | README, docs/_.md (non-history), .baoclaw/skills/_/SKILL.md                                                                                |
| DOCS-HISTORICAL                     | 95    | 1,447       | docs/history/**, \_plan/**, tracked artifacts/**                                                                                           |
| MANIFEST                            | 16    | 126         | Cargo.toml, 6 package.json, deploy/ units + plists + ps1                                                                                   |
| EXTERNAL                            | 1     | 14          | `.github/workflows/ci.yml` (paths `baoclaw-core/`); plus repo URL in LICENSE (counted under OTHER)                                         |
| OTHER (small)                       | 10    | 69          | CHANGELOG.md, Makefile, .gitignore, .mimosa policy, .baoclaw/specs/**, examples/fixtures; Cargo.lock + package-lock = regenerate           |
| PERSISTED-STATE (live `~/.baoclaw`) | 659   | —           | read-only grep, see §5; NOT part of the repo                                                                                               |

## 2. Distinct env-var list (complete, 31)

Production, read in code (24):

| Env var                                                                                               | Read at                                                                                                                                                                                                                                                                                 |
| ----------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `BAOCLAW_HOME`                                                                                        | baoclaw-core/src/config.rs, engine/session_persistence.rs, mesh/events_feed.rs, mesh/state.rs, shared_client/team.rs, bin/bao-team.rs, ts-ipc/cli.ts + config.ts, gateways/telegram/escalations.ts, gateways/web/{server.ts,baoclaw-web.sh}, install.sh, scripts/sync-skills-catalog.sh |
| `BAOCLAW_CONFIG_PATH`                                                                                 | baoclaw-core/src/config.rs, ts-ipc/config.ts                                                                                                                                                                                                                                            |
| `BAOCLAW_PROFILE`, `BAOCLAW_MODEL`, `BAOCLAW_API_TYPE`, `BAOCLAW_MAX_TURNS`, `BAOCLAW_MAX_BUDGET_USD` | baoclaw-core/src/config.rs (mirrored in ts-ipc knobs)                                                                                                                                                                                                                                   |
| `BAOCLAW_WAKE_WEBHOOK_TOKEN`                                                                          | config.rs, engine/wake_webhook.rs                                                                                                                                                                                                                                                       |
| `BAOCLAW_SANDBOX_IMAGE`                                                                               | engine/sandbox/mod.rs, startup.rs                                                                                                                                                                                                                                                       |
| `BAOCLAW_CAS_FORCE_REHASH`                                                                            | mesh/cas_memo.rs, mesh/cas_publish.rs                                                                                                                                                                                                                                                   |
| `BAOCLAW_API_KEY`                                                                                     | tools/builtins/bash_tool.rs                                                                                                                                                                                                                                                             |
| `BAOCLAW_CORE_BIN`, `BAOCLAW_TEAM_BIN`, `BAOCLAW_BIN_DIR`                                             | install.sh, start.sh, ts-ipc/cli.ts, gateways/web/baoclaw-web.sh                                                                                                                                                                                                                        |
| `BAOCLAW_WEB_HOST`, `BAOCLAW_WEB_TOKEN`                                                               | gateways/web/src/server.ts, ts-ipc/config.ts                                                                                                                                                                                                                                            |
| `BAOCLAW_TELEGRAM_CWD`, `BAOCLAW_TELEGRAM_SESSION`, `BAOCLAW_TG_THINKING`                             | gateways/telegram/src/{daemon,gateway}.ts, ts-ipc/cli.ts                                                                                                                                                                                                                                |
| `BAOCLAW_FEISHU_SESSION`, `BAOCLAW_FEISHU_BOT_OPEN_ID`                                                | gateways/feishu/src/{daemon,gateway}.ts                                                                                                                                                                                                                                                 |
| `BAOCLAW_WHATSAPP_SESSION`                                                                            | gateways/whatsapp/src/daemon.ts                                                                                                                                                                                                                                                         |
| `BAOCLAW_CONFIG`                                                                                      | gateways/whatsapp/src/config.test.ts (test)                                                                                                                                                                                                                                             |
| `BAOCLAW_VIM`                                                                                         | ts-ipc/cli.ts                                                                                                                                                                                                                                                                           |
| `BAOCLAW_LOG_FORMAT`                                                                                  | ts-ipc/logger.ts                                                                                                                                                                                                                                                                        |
| `BAOCLAW_FORCE_PATCH`                                                                                 | gateways/whatsapp/scripts/apply-crypto-patch.cjs                                                                                                                                                                                                                                        |
| `BAOCLAW_DAEMON_MODE`                                                                                 | deploy/systemd/baoclaw.service, deploy/launchd/com.baoclaw.daemon.plist                                                                                                                                                                                                                 |

Test-only (2): `BAOCLAW_TEST_CRASH_WORKER`, `BAOCLAW_TEST_DB_PATH` (tests/catalog_event_log_tests.rs).
Docs-only, no live reader (2): `BAOCLAW_LOG_LEVEL`, `BAOCLAW_WHISPER_BIN`.

Each is a migration row: with a clean break, all become `KERVAN_*` and callers/scripts/unit files
(`deploy/systemd/*.service`, live systemd user instances) change in lockstep.

## 3. URN namespace touchpoints (CODE-PROTOCOL — single-source-of-truth candidates)

`urn:baoclaw` appears 648× across 103 tracked files (82 of them code/tests; 30 test files pin the literal
in assertions and **must be updated together with the namespace swap**). Non-test construction/validation sites:

Construction:

- baoclaw-core/src/engine/catalog/entry.rs:107 — `format!("urn:baoclaw:{}:{}:{}", …)` (canonical IndexEntry URN builder)
- baoclaw-core/src/engine/catalog/entry.rs:111–115 — `IndexEntry::parse_urn` + error string (the single validator; rejects other prefixes)
- baoclaw-core/src/engine/catalog/deliverable.rs:159 — `urn:baoclaw:deliverable:{}:{}`
- baoclaw-core/src/mesh/cas_publish.rs:67 — `urn:baoclaw:artifact:{project_slug}:{sha256}`
- baoclaw-core/src/mesh/identity.rs:19,70 — `pub const NODE_URN_PREFIX = "urn:baoclaw:node:"` + node URN build
- baoclaw-core/src/mesh/discovery.rs:230 — fallback `urn:baoclaw:node:{node_id}`
- baoclaw-core/src/engine/fixture/router/mod.rs:54 — `ARTIFACT_URN_PREFIX = "urn:baoclaw:artifact:"`
- baoclaw-core/src/bin/bao-team.rs:2623 — CLI-side artifact URN construction
- baoclaw-core/src/mesh/discovery.rs:26 — `MESH_SERVICE_TYPE = "_baoclaw-mesh._tcp.local."` (mDNS service identity)

Prefix checks / parsing (behavioral, not just cosmetic):

- mesh/mailbox.rs:1284 and mesh/noise.rs:194 — `strip_prefix(NODE_URN_PREFIX)` (handshake/mailbox routing)
- engine/catalog/federation/cross_lineage.rs:33,44,63 — `starts_with("urn:baoclaw:")` lineage walks
- engine/catalog/store.rs:1129, mesh/bridge.rs:71, engine/team/remote_dispatch/cas_return.rs:138,
  engine/team/tui_navigator/{causal_tree.rs:54,data.rs:54}, shared_client/catalog.rs:72,167,361,443,
  bin/bao-team.rs:1774,1826,2056,2154,2268,2601 — dispatch on `urn:baoclaw:` prefix
- engine/catalog/events/types.rs — `validate_stream_id` accepts `entry/urn:baoclaw:…` stream ids (⇒ persisted event-log keys embed the namespace)

IPC/schema: no brand in method names (`ts-ipc/protocol.ts` parity is method names only), but stream ids,
catalog events, and CAS records crossing the wire carry URNs — protocol-level identity via data, not schema.

## 4. Centralization assessment

**The brand is scattered, not centralized.** Evidence:

- Exactly **3 brand constants exist** (`NODE_URN_PREFIX`, `ARTIFACT_URN_PREFIX`, `MESH_SERVICE_TYPE`); the
  canonical URN builder itself (entry.rs:107) uses a raw literal, as do cas_publish.rs:67 and deliverable.rs:159.
- **438 raw `.baoclaw` / `baoclaw.sock` path-literal occurrences** inside code dirs (home-dir defaults, socket
  name, config paths) — no `brand::home()` helper; `~/.baoclaw` is spelled out at each read site.
- ~24 distinct `BAOCLAW_*` env-var names written as bare string literals at ~40 read sites (Rust + TS), no shared prefix constant.
- Binary names `baoclaw-core` / `bao-team` live in Cargo.toml `[[bin]]`/package name, install.sh, start.sh,
  CI, and deploy units (the `bao-` short form is invisible to a `baoclaw` grep — see §1 row 2).

A future-proof `brand` module (one-file rename) would need roughly these constants (observation only):
`BRAND_NAME` ("kervan"), `HOME_DIR_NAME` (".kervan"), `ENV_PREFIX` ("KERVAN_"), `SOCKET_NAME`
("kervan.sock"), `URN_NAMESPACE` ("urn:kervan:"), `MDNS_SERVICE_TYPE` ("_kervan-mesh._tcp.local."),
plus the two binary names. Everything else (logs, prompts, docs) can stay greppable literals.

## 5. PERSISTED-STATE inventory (live `~/.baoclaw`, read-only grep)

Command: `grep -rli baoclaw ~/.baoclaw --include=*.json --include=*.jsonl --include=*.log --include=*.db`
(excluding `bin/`, `node_modules/`) → **659 files**; of those, 123 carry `urn:baoclaw`.

Migration-critical (carry the URN namespace; a swap without transforming orphans pinned peers / artifacts):

| File                                                                        | URN kind                        | Shape                                                                                                                      |
| --------------------------------------------------------------------------- | ------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `mesh_identity.json`                                                        | `urn:baoclaw:node:*`            | **Transform** — own node URN; key material is Ed25519 (brand-independent), a string rewrite of the urn field is sufficient |
| `mesh_peers.json`                                                           | `urn:baoclaw:node:*`            | **Transform** — pinned peer URNs; left as-is they stop matching `NODE_URN_PREFIX` after swap → orphaned peers              |
| `mailbox-journal.jsonl`                                                     | `urn:baoclaw:node:*`            | Transform (journal) or reset (bounded history)                                                                             |
| `events/live.jsonl`                                                         | 11× `urn:baoclaw:node`          | Reset is acceptable (live feed)                                                                                            |
| `memory.jsonl`                                                              | brand + urn mentions            | Transform or reset; single-writer — daemon must be stopped during any rewrite                                              |
| `evolution/**` (8 files), `sessions/**` (90 files)                          | urns inside transcripts/records | Historical records — freeze/leave; old sessions simply won't resolve urns under the new namespace                          |
| `skills/**` (4), `gateways/web/public/**` (2), `docs/INTERNALS.md` copy (1) | copied docs                     | Refresh from repo on next sync                                                                                             |
| `cron.json`                                                                 | **0 matches**                   | no action                                                                                                                  |
| `fixtures/`, `_fixture/`, `catalog/` dag registries                         | no `urn:baoclaw` found          | project slugs may contain "baoclaw" strings but not namespace urns — verify at migration time                              |
| 7× `config.json.bak-*`, `daemon.log*`                                       | brand in paths/text             | cosmetic; logs stay, backups can be dropped                                                                                |

The directory itself (`~/.baoclaw`, incl. `bin/` launchers and the systemd unit env) renames to `~/.kervan`
as part of the cut-over. **Laptop node**: same inventory expected offline — ops follow-up, not attempted here.

## 6. EXTERNAL

- GitHub repo `ozgurulukir/BaoClaw-personal` — rename via repo settings; git redirects keep old clone URLs working.
- `.github/workflows/ci.yml` — 14 refs, all `baoclaw-core/` paths (no dependabot.yml exists; no badges found in living docs).
- `LICENSE` + `ATTRIBUTION.md` reference the upstream fork (`baohx/BaoClaw`) — **must retain** upstream attribution regardless of rename; only the personal-fork URL updates.
- 22 files reference `BaoClaw-personal`/`ozgurulukir`; 20 are historical docs/plans needing no rewrite.

## 7. Historical docs recommendation

**FREEZE, don't rewrite.** 95 historical files (docs/history/**, \_plan/**, tracked artifacts/**) hold 1,447 of
the 5,363 brand occurrences (27%). They are dated records; rewriting them would falsify history for zero
functional gain and inflate the rebrand diff ~3.5×. The only living-doc sweep is the 26 DOCS-LIVING files
(README, docs/*.md, skills), which must move with the code per the docs-parity invariant.

## 8. Regenerates (excluded from counts)

`baoclaw-core/Cargo.lock`, root `package-lock.json`, `target/`, `node_modules/`, `.baoclaw/worktrees/` —
all re-derive from manifests after the rename; no manual edits.

---

_Refs: pre-ADR input for the kervan clean-break rebrand decision._
