/** Shared session snapshot, daemon health, process stats, and stall types (#776, #777, #802, #803, #804). */

export interface ProcessStats {
  /** Daemon process id that answered the probe (#863). */
  pid?: number;
  rss_bytes: number | null;
  cpu_secs: number | null;
  open_fds: number | null;
  threads: number | null;
  /** CPU percent over the trailing 60s window; null before a second sample. */
  cpu_pct?: number | null;
  loop_lag_ms?: number | null;
  loop_lag_p99_ms?: number | null;
  runtime_starved?: boolean;
}

export interface StallIncident {
  timestamp: string;
  session_id: string;
  stalled_secs: number;
  model: string;
}

export interface SessionInfoResult {
  session_id: string;
  cwd: string;
  message_count: number;
  client_count: number;
  model: string;
  created_at: string;
  last_active: string;
  turn_busy?: boolean;
  turn_started_at?: string | null;
  last_progress_at?: string | null;
  turn_stalled?: boolean;
  current_tool?: string | null;
  current_tool_elapsed_ms?: number | null;
  tool_overdue?: boolean;
}

/** One row from `sessionsList`; overlapping names mirror `session.info` (#776, #803, #804). */
export interface SessionsListEntry {
  session_id: string;
  kind:
    | "home"
    | "user"
    | "web"
    | "tui"
    | "mesh-cli"
    | "team_agent"
    | "fixture"
    | "cron"
    | "wake";
  cwd: string;
  model: string;
  attached_clients: number;
  turn_busy: boolean;
  last_active_at: string;
  turn_started_at?: string | null;
  last_progress_at?: string | null;
  turn_stalled?: boolean;
  tokens_in?: number | null;
  tokens_out?: number | null;
  cost_usd?: number | null;
  recent_tools?: string[];
  current_tool?: string | null;
  current_tool_elapsed_ms?: number | null;
  tool_overdue?: boolean;
}

export interface SessionsListResult {
  uptime_s: number;
  live_sessions: number;
  attached_clients: number;
  sessions: SessionsListEntry[];
  persisted_total: number;
  persisted_hidden: number;
  truncated: boolean;
  pruned_total: number;
  last_prune_at: string | null;
  stalled_sessions?: number;
  recent_stalls?: StallIncident[];
  process?: ProcessStats;
  log_sink?: "journal" | "file" | "stderr";
  log_path?: string | null;
  log_bytes?: number | null;
  log_rotated_at?: string | null;
}

/** One crash artifact, reduced to what names the fault (#807). */
export interface CrashSummary {
  timestamp: string;
  pid: number;
  version: string;
  message: string;
}

/** Pre-handshake-safe daemon counts: no per-session workspace data (#777, #802, #803). */
export interface HealthResult {
  uptime_s: number;
  version: string;
  live_sessions: number;
  attached_clients: number;
  last_crash: CrashSummary | null;
  crash_artifacts: number;
  /** True when the crash dir scan stopped at MAX_SCANNED_ENTRIES (#818). */
  scan_truncated?: boolean;
  pruned_total: number;
  last_prune_at: string | null;
  stalled_sessions?: number;
  recent_stalls?: StallIncident[];
  process?: ProcessStats;
  log_sink?: "journal" | "file" | "stderr";
  log_path?: string | null;
  log_bytes?: number | null;
  log_rotated_at?: string | null;
  /** Global config file the daemon was started with (`--config` wins). */
  config_path?: string;
  session_models?: Array<{
    session_id: string;
    kind: string;
    model: string;
    turn_busy: boolean;
  }>;
}
