/**
 * Allowlist for the browser→daemon `rpc` passthrough action.
 *
 * The passthrough used to forward ANY method string to the daemon, which
 * let a page (or a payload that XSSed one) mutate global config, trust
 * state, and permissions in a single call — defeating the deliberate
 * fail-closed design of the adjacent mailbox whitelist. Every method the
 * frontend actually sends (management panels, search, history tail,
 * project switching) is enumerated here; anything else is rejected before
 * it reaches the daemon. New panels must add their methods explicitly.
 */
export const RPC_ALLOWED_METHODS: ReadonlySet<string> = new Set([
  // Session / tab plumbing
  "session.tokens",
  "talkTail",
  "searchHistory",
  "projectsList",
  "projectsNew",
  // Model panel
  "config.model",
  "switchModel",
  // Tools / specs
  "toolHealth",
  "specList",
  "specNew",
  "specShow",
  "specStatus",
  "specRun",
  "specEdit",
  // Git / memory
  "gitCommit",
  "memoryList",
  "memoryAdd",
  "memoryDelete",
  // Cron panel
  "cronList",
  "cronAdd",
  "cronToggle",
  "cronRemove",
  // MCP panel
  "listMcpServers",
  "mcpRefresh",
  // Tasks panel
  "taskList",
  "taskCreate",
  "taskStop",
  // Graph & DAG panel
  "teamList",
  "teamGet",
  "catalogWhy",
  "catalogHistory",
]);

export function isRpcMethodAllowed(method: unknown): boolean {
  return typeof method === "string" && RPC_ALLOWED_METHODS.has(method);
}
