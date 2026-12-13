/**
 * Wire-true result payloads for RPCs and stream events whose shapes were
 * previously untyped at the call sites. Shapes mirror the hand-written
 * `json!` literals and `Serialize` structs in:
 *
 * - kervan-core/src/ipc/handlers/model.rs        (modelList)
 * - kervan-core/src/shared_client/git.rs         (gitPrList, gitBranchList,
 *   gitConflictCheck)
 * - kervan-core/src/shared_client/template.rs    (templateList,
 *   templateExport)
 * - kervan-core/src/shared_client/history.rs     (talkTail, via
 *   ipc::message_format::message_to_tail_entry)
 * - kervan-core/src/shared_client/permissions.rs (permissionStatus,
 *   permissions.info — the serialized `ToolPermissionContext`)
 * - kervan-core/src/engine/query_engine.rs       (result stream event)
 * - kervan-core/src/models/message.rs            (`Usage`)
 * - kervan-core/src/shared_client/{spec,team,system,catalog}.rs (#1005)
 *
 * `list` verbs that fail answer `{"error": "..."}` instead of the success
 * payload, so their success-only fields are optional.
 */

import type { CatalogEntry } from "./payloads.js";

// ── Model & Routing ──

/** Wire shape of one `modelList` entry (`ModelInfo`, engine/model_router/types.rs). */
export interface ModelListItem {
  name: string;
  provider: string;
  /** Maximum context window in tokens. */
  max_tokens: number;
  cost_per_1k_input: number;
  cost_per_1k_output: number;
  capabilities: string[];
  /** Higher = more preferred when multiple models match. */
  priority: number;
}

export interface ModelListResult {
  models: ModelListItem[];
  count: number;
}

// ── Git Integration ──

/** Wire shape of one `gitPrList` entry (PrInfo, engine/git_integration/types.rs). */
export interface PullRequestListItem {
  number: number;
  title: string;
  state: string;
  author: string;
  base_branch: string;
  head_branch: string;
  /** ISO-8601 creation timestamp. */
  created_at: string;
  url: string;
}

export interface GitPrListResult {
  pull_requests?: PullRequestListItem[];
  count?: number;
  error?: string;
}

/** Wire shape of one `gitBranchList` entry. */
export interface BranchListItem {
  name: string;
  is_current: boolean;
  ahead: number;
  behind: number;
  /** Short hash; empty when the branch has no commits. */
  last_commit: string;
  last_commit_msg: string;
}

export interface GitBranchListResult {
  branches?: BranchListItem[];
  count?: number;
  error?: string;
}

/** Wire shape of one `gitConflictCheck` entry. */
export interface ConflictFileItem {
  file: string;
  resolved: boolean;
}

export interface GitConflictCheckResult {
  conflicts?: ConflictFileItem[];
  count?: number;
  has_conflicts?: boolean;
  error?: string;
}

// ── Prompt & Flow Templates ──

/** Wire shape of one `templateList` entry (engine/template/types.rs `Template`). */
export interface TemplateListItem {
  name: string;
  trigger: string;
  description: string;
  version: string;
  author: string;
  builtin: boolean;
  tags: string[];
  variables_count: number;
  steps_count: number;
}

export interface TemplateListResult {
  templates: TemplateListItem[];
  count: number;
}

export interface TemplateExportResult {
  name: string;
  /** The exported template as parsed JSON (`Value`; Null only on a parse hiccup). */
  template: unknown;
}

// ── Chat History: talkTail ──

/** One tool call attached to an assistant tail entry. */
export interface TalkTailToolInfo {
  name: string;
  id: string;
  /** Joined rich-input details (command/path/pattern/...); absent when none. */
  detail?: string;
  /** The paired tool result; absent when the daemon has none recorded. */
  result?: unknown;
}

/**
 * Wire shape of `models::message::Usage`, stated once for every surface that
 * carries it: the `usage` field of tail entries and of the `result` stream
 * event (`QueryResult.usage`), and the same keys as accumulated deltas inside
 * `state_update` patches — a patch consumer must tolerate absent keys, the
 * struct itself always serializes all four (Rust `Option` as null, never
 * omitted). The legacy OpenAI-style `prompt_tokens`/`completion_tokens`/
 * `total_tokens`/`cost` names are retracted rather than declared (wire-or-remove).
 */
export interface UsagePayload {
  input_tokens: number;
  output_tokens: number;
  /** Rust `Option` — serialized as null, never omitted. */
  cache_creation_input_tokens: number | null;
  cache_read_input_tokens: number | null;
}

/**
 * One `talkTail` message entry (`message_to_tail_entry`). User, assistant and
 * system entries share the base; the optional fields are variant-specific and
 * added by the daemon only when they carry data.
 */
export interface TalkTailMessage {
  role: string;
  text: string;
  timestamp: string;
  /** 1-based position of the message in the full transcript. */
  turn: number;
  /** Assistant only. Rust `Option` — null when unrecorded. */
  cost_usd?: number | null;
  /** Assistant only (rich view). Rust `Option` — null when unrecorded. */
  duration_ms?: number | null;
  /** Assistant only (rich view). */
  usage?: UsagePayload;
  /** Assistant only (rich view); present when non-empty. */
  tools?: TalkTailToolInfo[];
  /** User entries that only carry a tool result. */
  is_tool_result?: boolean;
  tool_use_id?: string;
  result_output?: unknown;
  is_error?: boolean;
}

export interface TalkTailResult {
  messages: TalkTailMessage[];
  count: number;
  /** Total messages in the session, not just the returned tail. */
  total: number;
}

// ── Permission Gate ──

/** One flattened row of the `permissionStatus` rule listing. */
export interface PermissionStatusRule {
  id: string;
  description: string;
  tool: string;
  /** The rule glob, or "*" when unset. */
  action: string;
  target_pattern: string | null;
  require_confirmation: boolean;
  auto_deny: boolean;
  category: string;
  source: string;
}

export interface PermissionStatusResult {
  rules: PermissionStatusRule[];
  count: number;
  mode: string;
}

/** Wire shape of one stored rule (`PermissionRule`, permissions/manager.rs). */
export interface PermissionRuleView {
  tool_name: string;
  /** Null when the rule matches every target. */
  rule_content: string | null;
}

/**
 * Wire shape of the `permissions.info` result: the serialized
 * `ToolPermissionContext`. Rule maps are objects keyed by rule source
 * (e.g. `{user: [...]}`).
 */
export interface PermissionsInfoResult {
  mode: string;
  additional_search_dirs: string[];
  additional_write_dirs: string[];
  always_allow_rules: Record<string, PermissionRuleView[]>;
  always_deny_rules: Record<string, PermissionRuleView[]>;
  always_ask_rules: Record<string, PermissionRuleView[]>;
  auto_allow_channels: Record<string, boolean>;
  ask_timeout_secs: number;
  /** OS temp dir seeded into the write boundary at startup (#1082). */
  allow_temp_scratch_writes: boolean;
  persist_grants: boolean;
}

// ── Stream events ──

// ── Gateway tool-result image probes ──

/** One item of a content-array tool result (MCP image blocks). */
export interface ToolResultImageItem {
  type?: string;
  source?: { type?: string; media_type?: string; data?: string };
  /** MCP placement: base64 image data at the top level of the item. */
  data?: string;
  mimeType?: string;
  media_type?: string;
}

/**
 * Image-bearing shapes a gateway may find in a `tool_result` `output`:
 * a top-level image block (image tools), a bare top-level MCP image
 * (`data` + `mimeType` at the root), or a `content` array (MCP tools).
 * Everything is optional — the probe only looks for these keys and renders
 * the output as text otherwise.
 */
export interface ToolResultImageProbe {
  type?: string;
  prompt?: string;
  source?: { type?: string; media_type?: string; data?: string };
  /** Bare top-level MCP image: base64 data at the root. */
  data?: string;
  mimeType?: string;
  content?: ToolResultImageItem[];
}

// ── Gateway command results (#1005) ──

/** Wire shape of `specEdit` (shared_client/spec.rs). */
export interface SpecEditResult {
  feature_name: string;
  phase: string;
  content: string;
}

/** Wire shape of `teamAbort` (shared_client/team.rs scm_team_abort). */
export interface TeamAbortResult {
  team_id: string;
  status: string;
  message: string;
}

/** Wire shape of `config.show`: full masked config under `config`; only headline fields named. */
export interface ConfigShowResult {
  config: {
    model?: string;
    primary_profile?: string;
    mesh?: { enabled?: boolean; [key: string]: unknown };
    [key: string]: unknown;
  };
}

/** Wire shape of `catalogList` (shared_client/catalog.rs scm_catalog_list). */
export interface CatalogListResult {
  entries: CatalogEntry[];
  count: number;
}

/** Wire shape of `catalogQuery` (shared_client/catalog.rs scm_catalog_query). */
export interface CatalogQueryResult {
  results: CatalogEntry[];
  count: number;
}
