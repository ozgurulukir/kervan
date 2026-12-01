/**
 * Strongly-typed payload and parameter schemas for Kervan daemon RPCs.
 */

// ── Common IPC Payloads ──

export interface ToolInfo {
  name: string;
  description: string;
  type: string;
  deferred?: boolean;
}

export interface ListToolsResult {
  tools: ToolInfo[];
  count: number;
}

export interface SkillInfo {
  name: string;
  path: string;
  source: string;
  description?: string;
  origin?: string;
}

export interface ListSkillsResult {
  skills: SkillInfo[];
  count: number;
}

export interface PluginInfo {
  name: string;
  version?: string;
  description?: string;
  path: string;
  source: string;
  has_tools: boolean;
  has_skills: boolean;
  has_mcp: boolean;
}

export interface ListPluginsResult {
  plugins: PluginInfo[];
  count: number;
}

export interface MemoryEntry {
  id: string;
  content: string;
  category: string;
  created_at: string;
  source?: string;
  importance?: number;
  pinned?: boolean;
  score?: number;
}

export interface MemoryAddParams {
  content: string;
  category?: string;
}

export interface MemoryAddResult {
  memory: MemoryEntry;
  created: boolean;
}

export interface MemoryListResult {
  memories: MemoryEntry[];
  count: number;
}

export interface MemoryDeleteResult {
  deleted: boolean;
}

export interface MemoryClearResult {
  cleared: number;
}

export interface MemoryStatsResult {
  total: number;
  by_category: Record<string, number>;
  active: number;
  archived: number;
}

export interface GitStatusResult {
  /** Absent on a detached HEAD — the daemon serializes `Option<String>`. */
  branch: string | null;
  has_changes: boolean;
  staged_files: string[];
  modified_files: string[];
  untracked_files: string[];
}

export interface GitDiffResult {
  diff: string;
}

export interface GitCommitParams {
  message: string;
}

export interface GitCommitResult {
  hash: string;
  message: string;
}

export interface CompactResult {
  tokens_saved: number;
  summary_tokens: number;
  tokens_before: number;
  tokens_after: number;
}

export interface SessionTokensResult {
  session_id: string;
  current_tokens: number;
  context_window: number;
  usage_percent: number;
  compact_threshold: number;
  threshold_ratio: number;
  tokens_until_compact: number;
  total_input_tokens: number;
  total_output_tokens: number;
  cache_creation_tokens?: number;
  cache_read_tokens?: number;
  message_count: number;
  model: string;
}

export interface SessionCostResult {
  session_cost_usd: number;
  total_input_tokens: number;
  total_output_tokens: number;
  input_cost: number;
  output_cost: number;
  input_price_per_mtok: number;
  output_price_per_mtok: number;
  model: string;
  pricing_configured: boolean;
}

export interface SessionInfoResult {
  session_id: string;
  cwd: string;
  message_count: number;
  client_count: number;
  model: string;
  created_at: string;
  last_active: string;
  /** A turn holds the daemon's submitter lock (#741); absent = unknown, not idle. */
  turn_busy?: boolean;
}

/** One row from `sessionsList`; overlapping names mirror `session.info` (#776). */
export interface SessionsListEntry {
  session_id: string;
  kind: "home" | "user" | "web" | "tui" | "mesh-cli" | "team_agent" | "fixture";
  cwd: string;
  /** Empty for a persisted-only row: there is no live engine to sample. */
  model: string;
  attached_clients: number;
  turn_busy: boolean;
  /** Empty for a persisted-only row. */
  last_active_at: string;
}

export interface SessionsListResult {
  uptime_s: number;
  live_sessions: number;
  attached_clients: number;
  sessions: SessionsListEntry[];
  persisted_total: number;
  /** Persisted entries neither in the retained window nor backed by a live row. */
  persisted_hidden: number;
  truncated: boolean;
  /**
   * Session ids archived by the retention pass since this daemon started:
   * registry rows removed plus stale orphan transcripts (#805).
   */
  pruned_total: number;
  /** RFC 3339 time of the last retention attempt; null = not yet run (#805). */
  last_prune_at: string | null;
}

/** One crash artifact, reduced to what names the fault (#807). */
export interface CrashSummary {
  /** RFC 3339 timestamp recorded by the panic hook. */
  timestamp: string;
  pid: number;
  version: string;
  /** First line of the panic message, capped. */
  message: string;
}

/** Pre-handshake-safe daemon counts: no per-session workspace data (#777). */
export interface HealthResult {
  uptime_s: number;
  version: string;
  live_sessions: number;
  attached_clients: number;
  /** Newest artifact from a previous process; null = nothing crashed (#807). */
  last_crash: CrashSummary | null;
  /** Artifacts on disk (bounded scan). Whether one is *news* is a journal fact:
   * a counter here could only mean "exists but was never announced". */
  crash_artifacts: number;
  /** #805 retention counters: daemon-level facts, so they survive the trust gate. */
  pruned_total: number;
  /** Time of the last retention *attempt*; null = not yet run. */
  last_prune_at: string | null;
}

export interface SubmitMessageParams {
  prompt: unknown;
  uuid?: string;
  attachments?: unknown[];
}

export interface SubmitMessageResult {
  turn_id?: string;
  status?: string;
  [key: string]: unknown;
}

export interface PermissionResponseParams {
  tool_use_id: string;
  decision: string;
  rule?: string;
}

export interface InitializeParams {
  cwd: string;
  model?: string;
  settings: Record<string, unknown>;
  protocol_version?: string;
  resume_session_id?: string;
  shared_session_id?: string;
}

export interface InitializeResult {
  session_id: string;
  model: string;
  [key: string]: unknown;
}

export interface TaskCreateParams {
  description: string;
  prompt: string;
}

export interface TaskCreateResult {
  task_id: string;
}

export interface TaskStatusParams {
  task_id: string;
}

export interface TaskStopParams {
  task_id: string;
}

export interface TaskStopResult {
  stopped: boolean;
}

// ── Wire-true payloads: background tasks, cron, wake, spec ──
// Shapes mirror the hand-written `json!` literals / Serialize structs in
// kervan-core/src/shared_client/{tasks,cron,wake,spec}.rs and
// kervan-core/src/engine/{task_manager,wake,spec_engine}.rs. Rust Option
// fields serialize as null (no skip_serializing_if), so unwrapped Options
// are `T | null`, never optional.

export type BgTaskStatus =
  "Running" | "Completed" | { Failed: string } | "Aborted";

export interface BackgroundTaskPayload {
  id: string;
  description: string;
  status: BgTaskStatus;
  created_at: string;
  completed_at: string | null;
  result: string | null;
  on_completion: string | null;
}

export interface TaskListResult {
  tasks: BackgroundTaskPayload[];
  count: number;
}

export interface CronJobPayload {
  id: string;
  name: string;
  prompt: string;
  schedule: string;
  cwd: string | null;
  enabled: boolean;
  created_at: string;
  last_run: string | null;
  last_result: string | null;
}

export interface CronAddResult {
  job: CronJobPayload;
}

export interface CronListResult {
  jobs: CronJobPayload[];
  count: number;
}

export interface WakeSubscriptionPayload {
  id: string;
  name: string;
  event_pattern: string;
  prompt: string;
  cwd: string | null;
  enabled: boolean;
  created_at: string;
  min_interval_secs: number;
  dedup_window_secs: number | null;
  quiet_hours: string | null;
  last_fired: string | null;
  last_result: string | null;
}

export interface WakeHistoryEntryPayload {
  id: string;
  timestamp: string;
  subscription: string;
  event_kind: string;
  action: "fired" | "skipped";
  detail: string | null;
  result: string | null;
}

export interface WakeAddResult {
  subscription: WakeSubscriptionPayload;
}

export interface WakeListResult {
  subscriptions: WakeSubscriptionPayload[];
  count: number;
}

export interface WakeStatusResult {
  subscriptions: WakeSubscriptionPayload[];
  count: number;
  history: WakeHistoryEntryPayload[];
  fired_total: number;
  skipped_total: number;
  wake_slots_available: number;
}

export type SpecWorkflow = "requirements_first" | "design_first";

export type SpecPhase =
  | "requirements"
  | "requirements_complete"
  | "design"
  | "design_complete"
  | "tasks"
  | "tasks_complete";

export type SpecType = "feature" | "bugfix";

export interface SpecTaskProgress {
  total: number;
  completed: number;
  in_progress: number;
}

export interface SpecSummaryPayload {
  feature_name: string;
  workflow: SpecWorkflow;
  phase: SpecPhase;
  spec_type: SpecType;
  task_progress: SpecTaskProgress | null;
}

export interface SpecNewResult {
  status: string;
  feature_name: string;
  config: {
    workflow: SpecWorkflow;
    phase: SpecPhase;
    spec_type: SpecType;
    created_at: string;
    updated_at: string;
  };
}

export interface SpecListResult {
  specs: SpecSummaryPayload[];
}

export type SpecShowResult = SpecSummaryPayload;

export type SpecStatusResult = SpecTaskProgress;

export type SpecRunResult =
  | { status: "ready"; task_id: string; task_description: string }
  | { status: "all_complete"; message: string };

export interface CronAddParams {
  name: string;
  prompt: string;
  schedule: string;
  cwd?: string;
}

export interface CronParams {
  id: string;
}

export interface WakeAddParams {
  name: string;
  /** Comma-separated event patterns: "team.completed", "task.*", "*" */
  event_pattern: string;
  prompt: string;
  cwd?: string;
  min_interval_secs?: number;
  dedup_window_secs?: number;
  quiet_hours?: string;
}

export interface WakeParams {
  id: string;
}

export interface ExportParams {
  output_path?: string;
}

export interface ExportResult {
  file_path: string;
  message_count: number;
  size_bytes: number;
}

export interface DocUploadParams {
  file_path: string;
}

export interface DocUploadResult {
  success: boolean;
  [key: string]: unknown;
}

export interface SearchHistoryParams {
  query: string;
  max_results?: number;
}

export interface SearchHistoryResult {
  results: Array<{
    timestamp?: string;
    session_id?: string;
    snippet?: string;
    text?: string;
    role?: string;
    [key: string]: unknown;
  }>;
  count: number;
}

export interface TalkTailParams {
  count?: number;
}

export interface SpecParams {
  feature_name: string;
}

export interface SpecNewParams {
  feature_name: string;
  workflow?: string;
  spec_type?: string;
}

export interface SpecRunParams {
  feature_name: string;
  task_id?: string;
}

export interface SpecEditParams {
  feature_name: string;
  phase: string;
}

export interface TeamSpawnParams {
  count?: number;
  mode: string;
  task: string;
  policy?: unknown;
  project?: string;
}

export interface TeamParams {
  team_id: string;
}

export interface TeamResultsAgent {
  id: string;
  status: string; // "pending" | "running" | "completed" | "failed" | "skipped"
  result: string | null;
  error: string | null;
  tokens_used: number;
  cost_usd: number;
}

export interface TeamResultsResult {
  team_id: string;
  status: string; // "pending" | "running" | "completed" | "failed" | "aborted"
  results: Record<string, string>;
  agents: TeamResultsAgent[];
  total_tokens: number;
  total_cost_usd: number;
}

export interface TeamSpawnAndRunParams {
  count?: number;
  mode: string;
  task: string;
  policy?: unknown;
  step_by_step?: boolean;
  team?: unknown;
  project?: string;
}

/** Wire shape of `engine::team::types::SubAgent` (render-relevant subset). */
export interface TeamAgentSummary {
  id: string;
  name: string;
  status: string; // "pending" | "running" | "completed" | "failed" | "skipped"
  dependencies?: string[]; // omitted by the daemon when empty
  tokens_used?: number;
  cost_usd?: number;
}

/**
 * Wire shape of a finished team entry in `projectsStatus.recent_teams`
 * (kervan-core/src/shared_client/projects.rs). Distinct from the active-team
 * summary: recent entries carry a `status` and no token/cost totals.
 */
export interface RecentTeamSummary {
  id: string;
  status: string;
  task: string;
  mode?: string;
  agent_count?: number;
}

/** Wire shape of `engine::team::types::AgentTeam` (teamList result item). */
export interface TeamListItem {
  id: string;
  name?: string;
  task: string;
  mode: string;
  status: string;
  /** Omitted by the daemon (`skip_serializing_if`) when the team has no agents. */
  agents?: TeamAgentSummary[];
  created_at: string;
  started_at?: string;
  completed_at?: string;
  total_tokens: number;
  total_cost_usd: number;
}

/** Wire shape of `engine::team::types::TeamSummary` (teamStatus summary). */
export interface TeamSummaryPayload {
  total_agents: number;
  pending_count: number;
  running_count: number;
  completed_count: number;
  failed_count: number;
  skipped_count: number;
  total_tokens: number;
  total_cost_usd: number;
}

/** Wire shape of the `teamStatus` result. */
export interface TeamStatusResult {
  team: {
    id: string;
    name?: string;
    task: string;
    mode: string;
    status: string;
    agents?: TeamAgentSummary[];
    total_tokens: number;
    total_cost_usd: number;
  };
  summary: TeamSummaryPayload;
}

export interface TeamResumeParams {
  team_id: string;
  injected_state?: Record<string, unknown>;
}

// Wire shape of the teamPause/teamResume acks
// (shared_client/team.rs scm_team_pause / scm_team_resume).
export interface TeamActionAck {
  team_id: string;
  paused?: boolean;
  resumed?: boolean;
  message: string;
}

export interface TeamInjectStateParams {
  team_id: string;
  state: Record<string, unknown>;
}

/** Wire shape of `shared_client::team::scm_team_spawn_and_run` result. */
export interface TeamSpawnAndRunResult {
  team_id: string;
  status: string;
  success: boolean;
  error?: string | null;
  total_tokens?: number;
  total_cost_usd?: number;
  duration_ms?: number;
  cwd?: string;
  project?: string;
}

// ── Central Catalog & Freshness ──

export interface CatalogListParams {
  category?: string;
  project?: string;
  limit?: number;
}

export interface CatalogGetParams {
  urn_or_path: string;
}

export interface CatalogQueryParams {
  query?: string;
  category?: string;
  project?: string;
  limit?: number;
}

export interface CatalogFreshnessParams {
  urn_or_path: string;
  cwd?: string;
}

export interface CatalogProvenance {
  project_slug: string;
  git_commit?: string;
  git_branch?: string;
  git_dirty?: boolean;
  team_id?: string;
  agent_id?: string;
  generator_model?: string;
  run_id?: string;
}

export interface CatalogEntry {
  urn: string;
  category: "artifact" | "skill" | "prompt" | "plugin" | "memory";
  name: string;
  relative_path: string;
  content_hash: string;
  size_bytes: number;
  created_at: string;
  updated_at: string;
  provenance: CatalogProvenance;
  metadata: Record<string, unknown>;
}

export interface FreshnessReport {
  urn: string;
  status:
    | { status: "fresh" }
    | { status: "stale"; details: Record<string, unknown> }
    | { status: "expired"; details: { elapsed_secs: number; ttl_secs: number } }
    | { status: "dirty"; details: { upstream_urns: string[] } }
    | { status: "missing" }
    | string;
  checked_at: string;
  message?: string;
  [key: string]: unknown;
}

export interface CatalogWatchFilterParams {
  stream_prefix?: string;
  event_types?: string[];
}

export interface CatalogWatchParams {
  from_seq?: number;
  stream_prefix?: string;
  event_types?: string[];
  filter?: CatalogWatchFilterParams;
}

export interface CatalogWatchResult {
  status: string;
  from_seq?: number | null;
}

export interface CatalogCheckpointParams {
  consumer: string;
  seq?: number;
}

export interface CatalogCheckpointResult {
  consumer: string;
  seq: number | null;
  updated?: boolean;
}

export interface CatalogEventNotification {
  seq: number;
  stream_id: string;
  version: number;
  event_type: string;
  schema_ver: number;
  payload: string;
  causation_id?: string | null;
  correlation_id?: string | null;
  recorded_at: string;
}

export interface CatalogHistoryParams {
  urn_or_path: string;
  at?: string | null;
  limit?: number;
}

export interface CatalogHistoryRecord {
  seq: number;
  stream_id: string;
  version: number;
  event_type: string;
  recorded_at: string;
  causation_id?: string | null;
  summary: string;
  details?: Record<string, unknown> | null;
}

export interface CatalogHistoryResult {
  urn: string;
  count: number;
  events: CatalogHistoryRecord[];
}

export interface CatalogWhyParams {
  urn_or_path: string;
  at?: string | null;
}

export interface CausalStep {
  seq?: number | null;
  node: string;
  relation: string;
  description: string;
  causation_id?: string | null;
}

export interface CatalogWhyResult {
  target_urn: string;
  is_stale: boolean;
  root_cause?: string | null;
  root_seq?: number | null;
  root_causation_id?: string | null;
  chain: CausalStep[];
  notes: string[];
}

export interface CatalogSubscribeParams {
  project?: string;
  urn_prefix?: string;
  category?: string;
}

export interface CatalogSubscribeResult {
  subscribed: boolean;
  message: string;
}

export interface CatalogUnsubscribeResult {
  unsubscribed: boolean;
  was_subscribed: boolean;
}

export interface ConfigReloadResult {
  success: boolean;
  config: Record<string, unknown>;
  non_reloadable_ignored?: string[];
}

export interface ConfigSetParams {
  key: string;
  value: unknown;
  confirm?: boolean;
}

export interface ConfigSetResult {
  success: boolean;
  key: string;
  value: unknown;
}

// ── Evolution: trajectory attribution (#382) ──
//
// Wire shape is `TrajectoryStats` in kervan-core/src/engine/evolution.rs.
// Counts are keyed by attribution value; a record with no attribution value
// appears in `total` but under no key, so the per-key sums are <= `total`.

export interface EvolutionStatsResult {
  success: boolean;
  total: number;
  /** Lines in the store that failed to parse (counted, never fatal). */
  unparsable_lines: number;
  by_outcome: Record<string, number>;
  by_agent_label: Record<string, number>;
  by_team_id: Record<string, number>;
  by_session_id: Record<string, number>;
  rated: number;
  /** `rated / total * 100`; 0 on an empty store. */
  rated_pct: number;
  bytes_on_disk: number;
  oldest_timestamp: string | null;
  newest_timestamp: string | null;
}

export interface EvolutionExportParams {
  /** Destination path for the training JSONL; parent dirs are created. */
  path: string;
}

export interface EvolutionExportResult {
  success: boolean;
  path: string;
  rows: number;
  /** Rows carrying a preference signal (not `neutral`). */
  rated_rows: number;
}

// ── Workspace Trust (Phase 2) ──

export type TrustScopeName = "full" | "read-only";
export type TrustVia =
  "interactive" | "cli" | "env" | "web" | "gateway" | "config";

export interface TrustWorkspace {
  path_sha256: string;
  canonical_path: string;
  git_remote?: string;
  scope: TrustScopeName;
  added_at: string;
  via: TrustVia;
  trust_model_version: number;
}

export interface TrustListResult {
  enabled: boolean;
  workspaces: TrustWorkspace[];
}

export interface TrustAddParams {
  path: string;
  /** Default: "read-only" (least privilege). */
  scope?: TrustScopeName;
  /** Audit label of the calling surface; never affects the decision. */
  via?: "web" | "gateway";
}

export interface TrustRevokeParams {
  /** 64-hex digest or any path spelling canonicalizing to the grant. */
  target: string;
}

export interface TrustMutationResult {
  success: boolean;
  entry?: TrustWorkspace;
  removed?: TrustWorkspace | null;
  enabled: boolean;
  hint?: string;
  /** Present when the canonical path does not exist on this host. */
  warning?: string;
}

export interface UnifiedSearchParams {
  query: string;
  scope?:
    | "all"
    | "memory"
    | "deliverable"
    | "decision"
    | "incident"
    | "mesh"
    | string;
  mesh_scope?: "local" | "mesh" | "all" | string;
  cross_project?: boolean;
  limit?: number;
}

export interface UnifiedSearchHit {
  kind: string;
  badge: string;
  title: string;
  project: string;
  reference: string;
  score: number;
  snippet: string;
  freshness_badge?: string;
  is_fresh?: boolean;
  locality?:
    | "Local"
    | {
        Remote: {
          node_urn: string;
          node_alias: string;
          owner_pubkey_hex: string;
        };
      };
  owner_pubkey_fingerprint?: string;
  metadata?: Record<string, unknown>;
}

export interface UnifiedSearchResult {
  query: string;
  scope: string;
  mesh_scope?: string;
  count: number;
  results: UnifiedSearchHit[];
  summary?: string;
  note?: string;
}

// ── Agent mailbox oversight (issue #136, read-only) ──

export interface MailboxProvenance {
  peer: string;
  alias: string | null;
  tier: string | null;
  attestation: "verified" | "invalid" | "missing" | "unknown_peer";
}

/** One envelope snapshot as rendered by the read-only oversight RPCs. */
export interface MailboxEnvelopeView {
  message_id: string;
  from: string;
  to: string;
  type: string;
  payload: unknown;
  correlation_id: string;
  reply_to: string | null;
  created_at: number;
  expires_at: number;
  ref_artifact_urn: string | null;
  ref_artifact_hash: string | null;
  sender_tier: string;
  /** Present on Queued entries: the peer the envelope is queued for. */
  queued_peer?: string;
  provenance: MailboxProvenance;
}

export interface MailboxListResult {
  folders: {
    inbox: MailboxEnvelopeView[];
    outbox: MailboxEnvelopeView[];
    queued: MailboxEnvelopeView[];
    expired: MailboxEnvelopeView[];
  };
  generated_at: number;
}

export interface MailboxDetailParams {
  message_id: string;
}

export interface MailboxDetailResult {
  message: MailboxEnvelopeView | null;
}

export interface MailboxThreadParams {
  correlation_id: string;
}

export interface MailboxThreadResult {
  correlation_id: string;
  messages: MailboxEnvelopeView[];
}

export interface MailboxPeerHealth {
  peer: string;
  alias: string;
  tier: string;
  inbox_depth: number;
  inbox_capacity: number;
  outbound_depth: number;
  drops: number;
}

export interface MailboxJournalStats {
  outbound_pending: number;
  peers_with_pending: number;
  inbox_depth: number;
  outbound_dropped: number;
  inbox_dropped: number;
  delivered_total: number;
  duplicates_suppressed: number;
  expired_dropped: number;
  stale_dropped: number;
  rejected_total: number;
  acked_total: number;
  wakes_fired: number;
}

export interface MailboxHealthResult {
  peers: MailboxPeerHealth[];
  /** Null when no mailbox leg is bound on the daemon. */
  journal_stats: MailboxJournalStats | null;
}

export interface MeshStatusResult {
  enabled: boolean;
  node_id: string;
  node_urn: string;
  alias: string;
  bind_addr: string;
  listen_port: number;
  active_peer_count: number;
  pending_consent_count: number;
  pinned_peer_count: number;
  discovery_enabled?: boolean;
  discovered_peer_count?: number;
  bridge_active_peer_count?: number;
  bridge_forwarded_event_count?: number;
  bridge_received_event_count?: number;
  /** Elevated inbound tool executions awaiting operator consent (#636). */
  pending_tool_consents?: MeshToolConsentRequest[];
}

export interface MeshToolConsentRequest {
  request_id: string;
  originating_node_id: string;
  executing_node_id: string;
  agent_name: string;
  tool_name: string;
  command_summary: string;
  /** Externally tagged: "Local" or { Remote: { node_urn, node_alias, owner_pubkey_hex } }. */
  locality?: string | { Remote: Record<string, string> };
  risk_tier: "low" | "medium" | "high" | "critical";
  requested_at: number;
}

export interface MeshPeer {
  node_id: string;
  node_urn: string;
  alias: string;
  trust_tier: string;
  endpoints: string[];
  allowed_projects?: string[];
  last_seen_at?: number;
}

export type MeshPeersResult = { peers: MeshPeer[] } | MeshPeer[];

export interface MeshDiscoveredPeer {
  alias: string;
  node_id: string;
  node_urn: string;
  endpoints?: string[];
  endpoint?: string;
  capabilities?: string[];
  reachability?: string;
}

export type MeshScanResult =
  { discovered: MeshDiscoveredPeer[] } | MeshDiscoveredPeer[];

export interface MeshPendingCandidate {
  candidate_peer: {
    alias: string;
    node_urn: string;
    node_id: string;
  };
  sas_code: string;
  remote_addr: string;
  created_at?: number;
}

export type MeshPendingResult =
  { pending: MeshPendingCandidate[] } | MeshPendingCandidate[];

export interface MeshPairResult {
  status: string;
  peer?: {
    alias: string;
    node_urn: string;
    node_id: string;
    trust_tier: string;
  };
  candidate_peer?: {
    alias: string;
    node_urn: string;
    node_id: string;
  };
  sas_code?: string;
}

// Projects payloads live in ./projects.ts (#788) — this file is over the cap.
export * from "./projects.js";
