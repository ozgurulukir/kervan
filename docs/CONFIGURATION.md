# Configuration (moved)

[Home](./README.md) > **Configuration (moved)**

The configuration reference was reorganized into the [Configuration](configuration/README.md) namespace. Old links and `#anchor` bookmarks should start there.

## Where to go now

- [Configuration Reference](configuration/layout-and-policies.md) — state directory layout and skill script policy.
- [Main Configuration](configuration/main-config.md) — the `~/.kervan/config.json` schema.
- [Provider Onboarding](configuration/provider-onboarding.md) — interactive `kervan init` wizard.
- [Provider Routing Headers](configuration/provider-routing-headers.md) — custom headers and provider routing rules.
- [Web UI Authentication](configuration/web-ui-auth.md) — web UI token and authentication settings.
- [MCP Servers](configuration/mcp-servers.md) — `mcp.json` server definitions.
- [CLI and IPC Safety Boundaries](configuration/cli-ipc-safety.md) — safety boundaries for CLI and IPC.
- [5-Tier Configuration Hierarchy](configuration/hierarchy.md) — precedence across configuration tiers.
- [Project-Local Overrides](configuration/project-overrides.md) — project config, instructions, and fleet visibility.
- [Dynamic Configuration Hot-Reload](configuration/hot-reload.md) — live reload commands, RPCs, and registry.
- [Bundled Skills](configuration/bundled-skills.md) — installer-managed vs user-authored skills.

## Memory maintenance keys

- `memory.cleanup_interval_hours` — decay/archive cadence (default `24`).
- `memory.consolidation_interval_hours` — cadence (default `24`, mirroring
  `cleanup_interval_hours`; `0` disables both stages), shared by the
  deterministic consolidation pass and idle-time proposal generation; proposals
  are applied only after explicit operator approval (`/memory approve <id>`).
- `memory.proposals` — stage-2 idle-time proposal opt-out (default `true`; set
  `false` to keep deterministic consolidation without model calls). Full key
  description: [Provider Routing Headers](configuration/provider-routing-headers.md).
