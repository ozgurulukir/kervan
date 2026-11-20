/**
 * Allowlist for the browser→daemon `rpc` passthrough action.
 *
 * The passthrough used to forward ANY method string to the daemon, which
 * let a page (or a payload that XSSed one) mutate global config, trust
 * state, and permissions in a single call — defeating the deliberate
 * fail-closed design of the adjacent mailbox whitelist. Every non-durable
 * method the frontend sends (management panels, search, history tail,
 * project switching) is enumerated here; anything else is rejected before
 * it reaches the daemon. New panels must add their methods explicitly.
 *
 * Durable-state mutators (cronAdd/Toggle/Remove, taskCreate, specRun,
 * gitCommit, memoryDelete, projectsNew) are deliberately absent: a rendering
 * slip in the browser origin must not become persistent prompt injection or
 * arbitrary-path project creation.
 */
export const RPC_ALLOWED_METHODS: ReadonlySet<string> = new Set([
  // Session / tab plumbing
  "session.tokens",
  "talkTail",
  "searchHistory",
  "projectsList",
  // Model panel
  "config.model",
  "switchModel",
  // Tools / specs
  "toolHealth",
  "specList",
  "specNew",
  "specShow",
  "specStatus",
  "specEdit",
  // Git / memory
  "memoryList",
  "memoryAdd",
  // Cron panel
  "cronList",
  // MCP panel
  "listMcpServers",
  "mcpRefresh",
  // Tasks panel
  "taskList",
  "taskStop",
  // Graph & DAG panel
  "teamList",
  "catalogWhy",
  "catalogHistory",
]);

export function isRpcMethodAllowed(method: unknown): boolean {
  return typeof method === "string" && RPC_ALLOWED_METHODS.has(method);
}
