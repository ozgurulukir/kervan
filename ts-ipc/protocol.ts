/**
 * Kervan IPC Protocol: Strongly-typed JSON-RPC 2.0 Contract
 * Single Source of Truth (SSOT) between Rust kervan-core and TypeScript clients.
 */

import type { IpcMethodName } from "./protocol/methods.js";

export * from "./protocol/types.js";
export * from "./protocol/methods.js";

/**
 * Complete runtime array of all daemon RPC methods.
 * Used for parity verification against kervan-core ClientMethod enum.
 */
export const ALL_IPC_METHODS: readonly IpcMethodName[] = [
  // Session & Core Lifecycle
  "initialize",
  "submitMessage",
  "abort",
  "shutdown",
  "updateSettings",
  "permissionResponse",
  "compact",
  "clearSession",
  "switchModel",

  // Read-Only Discoveries
  "listTools",
  "listMcpServers",
  "mcpRefresh",
  "listSkills",
  "listPlugins",
  "toolHealth",

  // Git Integration
  "gitStatus",
  "gitDiff",
  "gitCommit",
  "gitPrCreate",
  "gitPrList",
  "gitBranchList",
  "gitConflictCheck",

  // Task Management
  "taskCreate",
  "taskList",
  "taskStatus",
  "taskStop",

  // Long-Term Memory
  "memoryList",
  "memoryAdd",
  "memoryDelete",
  "memoryClear",
  "memoryStats",
  "memoryReload",
  "memoryArchive",
  "memoryRestore",
  "memoryArchiveList",
  "memoryCleanup",
  "memoryProposals",
  "memoryProposalsApprove",
  "memoryProposalsReject",

  // Cron & Automation
  "cronAdd",
  "cronRemove",
  "cronToggle",
  "cronList",

  // Event-driven wake-ups
  "wakeAdd",
  "wakeRemove",
  "wakeToggle",
  "wakeList",
  "wakeStatus",

  // Projects
  "projectsList",
  "projectsSwitch",
  "projectsNew",
  "projectsUpdateDesc",
  "projectsRemove",
  "projectsStatus",

  // Chat History & Search
  "talkTail",
  "searchHistory",
  "docUpload",
  "export",

  // Spec Workflow
  "specNew",
  "specList",
  "specShow",
  "specStatus",
  "specRun",
  "specEdit",

  // Sub-Agents & Team Orchestration
  "teamSpawn",
  "teamList",
  "teamStatus",
  "teamResults",
  "teamAbort",
  "teamExecute",
  "teamSpawnAndRun",
  "teamPause",
  "teamResume",
  "teamInjectState",
  "teamSubscribe",

  // Prompt & Flow Templates
  "templateList",
  "templateCreate",
  "templateDelete",
  "templateExport",
  "templateImport",

  // Model & Routing
  "modelList",
  "modelRoute",
  "modelBudget",

  // Telemetry & Observability
  "telemetryStats",
  "telemetryTrends",
  "telemetryExport",
  "telemetryEvents",
  "telemetry.setEnabled",

  // Permission Gate & Rules
  "permissionStatus",
  "permissionGrant",
  "permissionRevoke",
  "permissions.info",
  "permissions.addRule",
  "permissions.removeRule",
  "permissions.setMode",
  "permissions.setAutoAllow",
  "permissions.setAskTimeout",
  "permissions.setPersistGrants",

  // Workspace Trust (Phase 2) — authenticated surfaces only
  "trust.list",
  "trust.add",
  "trust.revoke",

  "evolution.rateTrajectory",
  "evolution.candidates",
  "evolution.stats",
  "evolution.export",

  // Session Metrics & Config
  "session.tokens",
  "session.cost",
  "session.info",
  "sessionsList",
  "health",
  "config.model",
  "config.show",
  "config.reload",
  "config.set",

  // Central Catalog & Freshness
  "catalogList",
  "catalogGet",
  "catalogQuery",
  "catalogFreshness",
  "catalogWatch",
  "catalogCheckpoint",
  "catalogHistory",
  "catalogWhy",
  "catalogFleetStatus",
  "catalogSubscribe",
  "catalogUnsubscribe",
  "unifiedSearch",

  // Distributed Fleet Mesh (Plan 23A - 23E)
  "meshStatus",
  "meshPeers",
  "meshPending",
  "meshScan",
  "meshPair",
  "meshApproveConsent",
  "meshRejectConsent",
  "meshBlock",
  "meshUnblock",
  "meshRemovePeer",
  "meshSetTier",
  "meshSetProjects",

  // Agent mailbox oversight (issue #136) — read-only
  "mailboxList",
  "mailboxDetail",
  "mailboxThread",
  "mailboxHealth",
] as const;

/**
 * JSON-RPC server-defined application error codes (the -32000..-32099
 * range is reserved for server errors by JSON-RPC 2.0). Mirrors the
 * `JSONRPC_*` constants in kervan-core/src/ipc/protocol.rs — the values
 * are wire contract, so both sides must change together.
 */
export const JSONRPC_APP_ERROR = -32000;
/**
 * Submit-path session-busy refusal. Historically overloaded: the
 * spec-engine failure path and the init protocol-version mismatch send
 * the same value, and the chat gateways key on it as "session busy" only
 * on the submit path — never mint a second constant with this value.
 */
export const JSONRPC_SESSION_BUSY = -32001;
/** Session mutation (compact, clear) refused because a turn is active. */
export const JSONRPC_SESSION_MUTATION_BUSY = -32002;
/** Project/workspace operation refused (registry, trust gate, scaffolding). */
export const JSONRPC_PROJECT_ERROR = -32003;

const METHOD_SET: ReadonlySet<string> = new Set(ALL_IPC_METHODS);

/**
 * Type guard to check if a given string is a valid Kervan IPC method name.
 */
export function isIpcMethod(name: string): name is IpcMethodName {
  return METHOD_SET.has(name);
}
