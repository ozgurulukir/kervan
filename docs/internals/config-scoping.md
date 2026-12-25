# Hierarchical Configuration Scoping

[Home](../../README.md) > [internals](./README.md) > **Hierarchical Configuration Scoping**

## 12. 🌐 Hierarchical Configuration Scoping & Launch Flags

To support flexible deployments, per-repository workspace configurations, and isolated automated testing, `kervan-core` implements a deterministic 5-tier configuration hierarchy:

$$\text{Defaults} \prec \text{Global Config} \prec \text{Project Config} \prec \text{Environment Variables} \prec \text{CLI Flags}$$

1. **Resolution Pipeline (`load_hierarchical_config`)**:
   - **Tier 1 (Defaults)**: Baseline built-in settings (`KervanConfig::default()`).
   - **Tier 2 (Global User Config)**: `~/.kervan/config.json` (or custom path via `--config <path>` or `KERVAN_CONFIG_PATH`).
   - **Tier 3 (Project-Local Config)**: `<cwd>/.kervan/config.json` merged via `merge_project_override`. If canonical path matches Tier 2, self-merge is deduplicated.
   - **Tier 4 (Environment Variables)**: `KERVAN_PROFILE`, `KERVAN_MODEL` (fallback `ANTHROPIC_MODEL`), `KERVAN_API_TYPE`, `KERVAN_MAX_TURNS`, `KERVAN_MAX_BUDGET_USD` applied via `apply_env_override`.
   - **Tier 5 (CLI Launch Flags)**: `--model <name>` and `--profile <name>` applied with highest priority.

2. **Security & Untrusted Repository Trust Model (`PROJECT_OVERRIDABLE_KEYS`)**:
   - Because `<cwd>/.kervan/config.json` is repository-controlled and untrusted, a blind deep-merge is forbidden to prevent credential exfiltration or permission boundary bypass.
   - Merging is strictly restricted to an allowlist SSOT: `PROJECT_OVERRIDABLE_KEYS`, derived from the project-writable rows of the descriptor table in `kervan-core/src/config_keys.rs` (currently `model`, `primary_profile` — which must reference an existing global profile name — `max_turns`, `max_budget_usd`, the eight `teams.*` overrides and `catalog.fleet_visibility`), so the allowlist can no longer drift from the table.
   - All denied keys (`api_key`, `base_url`, `openai_base_url`, `model_profiles`, `network`, `wake`, `permissions`, `teams.tool_permissions`, `teams.git_author`, MCP, gateways) are rejected with a warning naming only the key, never the value.

3. **Daemon CLI Launch Flags (`startup.rs`)**:
   - `--config <path>`: Directs the daemon to load from a custom file path rather than `~/.kervan/config.json`.
   - `--model <name>`: Overrides the active model across all tiers and syncs the model inside the active profile.
   - `--profile <name>`: Switches the active model profile at startup.
   - Supports both space-separated syntax (`--flag value`) and equals syntax (`--flag=value`).
   - **Missing-API-key warning**: when neither the primary profile's `api_key` nor the api_type's environment variable resolves a key, daemon startup prints an actionable warning (naming `kervan init`, the profile's config key, and the matching env var) instead of passing silently — an empty key previously surfaced only as a bare provider 401 at first use. The daemon still starts so gateways and IPC remain reachable.

---

Previous: [TypeScript Unified Config SDK](ts-config-sdk.md) | [Index](./README.md) | Next: [Node Identity & Secure Mesh Transport](mesh-transport.md)
