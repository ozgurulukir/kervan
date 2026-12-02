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
 * path project creation, or spec mutation.
 *
 * What that boundary is worth, stated accurately: the web surface is a
 * single-operator, token-authenticated surface, so the token is the trust
 * boundary. Those durable mutators stay operator-reachable through the
 * server-side slash-command bridge (/commit, /memory, /cron, /task,
 * /projects, /spec), and a page script reaches that bridge through the
 * `submit` action — so an XSS, or any other compromise of the page origin,
 * can invoke them by submitting a slash command. This allowlist therefore
 * bounds the `rpc` action only: it is defence-in-depth against a rendering
 * regression in the frontend, not a boundary against a compromised origin.
 */
export const RPC_ALLOWED_METHODS: ReadonlySet<string> = new Set([
  // Session / tab plumbing
  "session.tokens",
  "talkTail",
  "searchHistory",
  "projectsList",
  "sessionsList",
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
