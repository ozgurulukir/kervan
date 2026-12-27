/** Shared TypeScript schemas for telemetry RPCs (#799, #800, #814). */

export interface TelemetryStatsParams {
  since?: number;
}

export interface TelemetryStatsResult {
  total_turns: number;
  total_tokens: number;
  total_cost_usd: number;
  total_tools_called: number;
  sessions_count: number;
  files_modified: number;
  avg_response_time_ms: number;
  most_used_tool: string | null;
  first_recorded_at?: number | null;
  last_recorded_at?: number | null;
  failed_turns?: number;
  aborted_turns?: number;
  /** Promise-guard firings by trigger (#1058). Always present (0 when none). */
  promise_nudges_by_trigger?: Record<string, number>;
  /** Firings whose retry turn produced a tool call (#1058). */
  promise_nudge_retry_tool_calls?: number;
  /** Turns by spawning-path origin (#1106); ordinary user turns excluded. */
  turns_by_origin?: Record<string, number>;
  /** Tokens (in + out) by spawning-path origin (#1106). */
  tokens_by_origin?: Record<string, number>;
  /** Nearest-rank TTFT percentiles in ms over rows with a first_token_ms (#1167). */
  ttft_ms_p50?: number | null;
  ttft_ms_p90?: number | null;
  ttft_ms_p99?: number | null;
  /** Turns in the window that reported TTFT (#1167). */
  ttft_sample_count?: number;
  enabled: boolean;
  shell_usage?: TelemetryShellUsage;
  /** Lifetime policy-refusal shape counters (#1403), not `since`-filtered. */
  policy_refusals?: TelemetryPolicyRefusals;
}

export interface TelemetryPolicyRefusalKind {
  kind: string;
  refusals: number;
}

export interface TelemetryPolicyRefusalShape {
  shape: string;
  refusals: number;
}

export interface TelemetryPolicyRefusals {
  /** Refused Shell commands over loaded rows (top-1000 by count), not a lifetime exact sum. */
  total: number;
  /** Counts by closed refusal kind (SecurityError variant, permission_denied, or other_validation). */
  by_kind: TelemetryPolicyRefusalKind[];
  /** Counts by shell shape bit; a refusal with several bits counts in each. */
  shapes: TelemetryPolicyRefusalShape[];
}

export interface TelemetryShellUsageProgram {
  program: string;
  invocations: number;
}

export interface TelemetryShellUsageShape {
  shape: string;
  invocations: number;
}

export interface TelemetryShellUsage {
  /**
   * Totals over loaded rows (top-1000 by usage) — NOT filtered by `since`.
   * Counts Shell invocation attempts (including denied/failed calls).
   */
  programs: TelemetryShellUsageProgram[];
  shapes: TelemetryShellUsageShape[];
}

export interface TelemetryDailyEntry {
  date: string;
  turns: number;
  tokens: number;
  cost: number;
  tools: number;
  sessions: number;
}

export interface TelemetryTrendsResult {
  days: number;
  daily: TelemetryDailyEntry[];
  count: number;
}

export interface TelemetryExportResult {
  format: string;
  data: string;
}

export interface TelemetrySetEnabledResult {
  success: boolean;
  enabled: boolean;
  message?: string;
}

export interface TelemetryToolCallRecord {
  tool_name: string;
  duration_ms: number;
  success: boolean;
  permission_decision: string;
  timed_out?: boolean;
  /** Additive field; absent in older payloads means `normal`. */
  kind?: "normal" | "aborted" | "blocked" | "refused";
}

export interface TelemetryEventRecord {
  id: number;
  kind: "turn" | "tool_health" | string;
  timestamp: number;
  session_id: string | null;
  model: string | null;
  outcome: string | null;
  error_code: string | null;
  duration_ms: number | null;
  tokens_in: number | null;
  tokens_out: number | null;
  cost_usd: number | null;
  tool_calls?: TelemetryToolCallRecord[];
  tool_name: string | null;
  tool_status: string | null;
  detail: string | null;
  /** Promise-guard firing this turn followed (#1058); absent on ordinary turns. */
  nudge_trigger?: string;
  nudge_text_chars?: number;
  nudge_user_is_question?: boolean;
  retry_had_tool_call?: boolean;
  /** Spawning-path origin (#1106); absent on ordinary user turns. */
  origin?: string;
  /** First-token latency in ms (#1167); absent when no token arrived. */
  first_token_ms?: number | null;
  /** API attempts for the turn (#1167); absent on pre-#1167 tool-health rows. */
  attempts?: number | null;
}

export interface TelemetryEventsParams {
  count?: number;
  cursor?: string;
  since?: number;
}

export interface TelemetryEventsResult {
  events: TelemetryEventRecord[];
  next_cursor: string | null;
  has_more: boolean;
}

export interface TelemetryMethodMap {
  telemetryStats: {
    params: TelemetryStatsParams | void;
    result: TelemetryStatsResult;
  };
  telemetryTrends: {
    params: { days: number };
    result: TelemetryTrendsResult;
  };
  telemetryExport: {
    params: { format: string };
    result: TelemetryExportResult;
  };
  telemetryEvents: {
    params: TelemetryEventsParams | void;
    result: TelemetryEventsResult;
  };
  "telemetry.setEnabled": {
    params: { enabled: boolean };
    result: TelemetrySetEnabledResult;
  };
}
