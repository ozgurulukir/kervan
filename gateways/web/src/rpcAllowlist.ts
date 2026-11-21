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
 * gitCommit, memoryAdd, memoryDelete, projectsNew) and the spec
 * management family are deliberately absent: a rendering slip in the
 * browser origin must not become persistent prompt injection, arbitrary-
 * path project creation, or spec mutation. Every removed operation stays
 * operator-reachable through the server-side slash-command bridge
 * (/commit, /memory, /cron, /task, /projects, /spec), which is typed by
 * an operator and not reachable from page scripts.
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
  // Tools
  "toolHealth",
  // Memory (list view only)
  "memoryList",
  // Cron panel (list view only)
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
