/**
 * Common RPC types and definitions shared across all Kervan gateways
 * (Telegram, WhatsApp, Feishu, Web, CLI).
 */

// Canonical RPC payload shapes live in protocol/payloads.ts. Re-export them
// here so gateway consumers use the wire-true definitions (issue #606). The
// former hand-copies drifted; e.g. one declared GitStatusResult.branch as
// `string` while the daemon serializes `Option<String>` (null when detached).
export type {
  ToolInfo,
  SkillInfo,
  PluginInfo,
  CompactResult,
  GitStatusResult,
  GitCommitResult,
  GitDiffResult,
  ExportResult,
  ProjectSummary,
} from "../protocol/payloads.js";

// Gateway-local view type (no canonical RPC payload equivalent).
export interface HistoryEntry {
  role: string;
  text: string;
  timestamp?: string;
}

// Task/spec/cron/wake/memory wire shapes are owned by
// protocol/payloads.ts (BackgroundTaskPayload, CronJobPayload,
// WakeSubscriptionPayload, SpecSummaryPayload, MemoryEntry, …) — the
// gateway-local copies that used to live here drifted from the Rust
// handlers (blank spec names, phantom memory ids) and were removed; the
// bridge imports the wire-true payloads directly.

export interface ActiveTeamSummary {
  id: string;
  task: string;
  mode: string;
  agent_count: number;
  total_tokens?: number;
  total_cost_usd?: number;
}

/**
 * A `projectsList` row as the gateway sees it.
 *
 * Derived from the wire type so the `exists` rule (#788) is stated once, in
 * `protocol/projects.ts`. `cwd` is widened to optional and `path` added, because
 * the chat surfaces render whichever of the two the daemon filled in — including
 * the `home` pseudo-project and `projectsStatus`, which do not use the registry's
 * row shape. `active_teams` is replaced rather than intersected so the gateway
 * keeps its richer team summary; an intersection would have left the element type
 * un-narrowed.
 */
import type { ProjectSummary } from "../protocol/payloads.js";

export type ProjectInfo = Omit<ProjectSummary, "cwd" | "active_teams"> & {
  cwd?: string;
  path?: string;
  active_teams?: ActiveTeamSummary[];
};

export interface CommandDefinition {
  description: string;
  usage?: string;
  /** Mutates durable daemon state, grants trust, or disrupts the session; restricted to DMs (#672). */
  privileged?: boolean;
}

export interface GatewayAuthContext {
  /** True for 1-to-1 direct messages and authenticated single-operator web sessions; false for group chats. */
  isPrivateChat: boolean;
  transport?: string;
  senderId?: string;
}

export interface ParsedCommand {
  command: string;
  args: string;
}

export interface DaemonInfo {
  pid: number;
  session_id: string;
  cwd: string;
}

export interface DaemonMetrics {
  reconnectCount: number;
  lastConnectAt: Date | null;
}

// Wire-true team payload types: `TeamSummaryPayload` mirrors
// `engine::team::types::TeamSummary` (counts are *_count, never *_agents);
// `TeamListItem` mirrors `AgentTeam` as returned by teamList. The legacy
// phantom fields (completed_agents/total_agents) never existed on the wire
// and rendered as "undefined/undefined".
export type {
  TeamAgentSummary,
  TeamListItem,
  TeamStatusResult,
  TeamSummaryPayload,
} from "../protocol/payloads.js";
export type { TeamSummaryPayload as TeamSummary } from "../protocol/payloads.js";
export { teamProgressCounts } from "../protocol/teamCounts.js";

export interface TeamDetail {
  id: string;
  name?: string;
  mode: string;
  status: string;
  task: string;
  agents?: Array<{
    id: string;
    name?: string;
    status: string;
    dependencies?: string[];
  }>;
  waves?: Array<{
    wave: number;
    nodes: string[];
    parallel: boolean;
  }>;
  total_tokens?: number;
  total_cost_usd?: number;
}
