/**
 * Live sessions & daemon-health model (#1239, successor of
 * `livePanel.js` #804).
 *
 * Strictly observational: the panel only ever sends `sessionsList`
 * and renders the reply as text — zero mutation/termination actions.
 * Every string here is a display model; the Solid component renders
 * text nodes, so nothing needs HTML escaping.
 */
import { asArray, asRecord, displayOf, isFiniteNumber, numOf } from "./model";

export interface LiveSession {
  session_id?: unknown;
  kind?: unknown;
  cwd?: unknown;
  model?: unknown;
  attached_clients?: unknown;
  tokens_in?: unknown;
  tokens_out?: unknown;
  cost_usd?: unknown;
  turn_started_at?: unknown;
  last_progress_at?: unknown;
  turn_busy?: unknown;
  turn_stalled?: unknown;
  current_tool?: unknown;
  current_tool_elapsed_ms?: unknown;
  tool_overdue?: unknown;
}

export interface LiveProcess {
  rss_bytes?: unknown;
  cpu_secs?: unknown;
  open_fds?: unknown;
  threads?: unknown;
}

export interface LiveData {
  live_sessions?: unknown;
  attached_clients?: unknown;
  uptime_s?: unknown;
  stalled_sessions?: unknown;
  truncated?: unknown;
  persisted_hidden?: unknown;
  process?: LiveProcess;
  sessions?: LiveSession[];
}

export type SessionState = "STALLED" | "Busy" | "Idle";

export interface SessionRowModel {
  sessionId: string;
  kind: string;
  cwd: string;
  model: string;
  stateLabel: SessionState;
  badgeColor: string;
  clients: number;
  usage: string;
  turnStartedAt: string;
  lastProgressAt: string;
  busyDetail: string;
}

export interface LiveSummaryModel {
  liveSessions: string;
  attachedClients: string;
  uptimeS: string;
  stalledCount: number;
  processBits: string;
  truncatedNote: string | null;
}

export const LIVE_POLL_MS = 3000;

export function formatBytes(bytes: unknown): string {
  if (!isFiniteNumber(bytes)) return "-";
  return (bytes / (1024 * 1024)).toFixed(1) + " MiB";
}

export function formatUsage(session: LiveSession): string {
  if (
    session.tokens_in == null &&
    session.tokens_out == null &&
    session.cost_usd == null
  ) {
    return "-";
  }
  const tok = numOf(session.tokens_in) + numOf(session.tokens_out);
  const cost = isFiniteNumber(session.cost_usd)
    ? session.cost_usd.toFixed(4)
    : "0.0000";
  return tok + " tok \u00B7 $" + cost;
}

export function sessionState(session: LiveSession): {
  label: SessionState;
  color: string;
} {
  if (session.turn_stalled) return { label: "STALLED", color: "#e5534b" };
  if (session.turn_busy) return { label: "Busy", color: "#d29922" };
  return { label: "Idle", color: "#3fb950" };
}

export function sessionRowModel(session: LiveSession): SessionRowModel {
  const state = sessionState(session);
  const busyBits: string[] = [];
  if (session.turn_busy) {
    busyBits.push("busy");
    if (session.current_tool) busyBits.push(displayOf(session.current_tool));
    if (session.current_tool_elapsed_ms != null) {
      busyBits.push(
        Math.floor(numOf(session.current_tool_elapsed_ms) / 1000) + "s",
      );
    }
    if (session.tool_overdue) busyBits.push("overdue");
  }
  return {
    sessionId: displayOf(session.session_id),
    kind: displayOf(session.kind),
    cwd: displayOf(session.cwd, "-"),
    model: displayOf(session.model),
    stateLabel: state.label,
    badgeColor: state.color,
    clients: numOf(session.attached_clients),
    usage: formatUsage(session),
    turnStartedAt: displayOf(session.turn_started_at),
    lastProgressAt: displayOf(session.last_progress_at),
    busyDetail: busyBits.join(" \u00B7 "),
  };
}

export function liveSummaryModel(data: LiveData): LiveSummaryModel {
  const proc = asRecord(data.process) ?? {};
  const procBits = [
    proc.rss_bytes != null ? "RSS " + formatBytes(proc.rss_bytes) : null,
    isFiniteNumber(proc.cpu_secs)
      ? "CPU " + proc.cpu_secs.toFixed(1) + "s"
      : null,
    proc.open_fds != null ? "FDs " + displayOf(proc.open_fds) : null,
    proc.threads != null ? "Threads " + displayOf(proc.threads) : null,
  ].filter((b): b is string => b !== null);
  const stalled = numOf(data.stalled_sessions);
  return {
    liveSessions: displayOf(data.live_sessions, "0"),
    attachedClients: displayOf(data.attached_clients, "0"),
    uptimeS: displayOf(data.uptime_s, "0"),
    stalledCount: stalled,
    processBits: procBits.join(" \u00B7 "),
    truncatedNote: data.truncated
      ? displayOf(data.persisted_hidden, "0") +
        " older persisted sessions hidden"
      : null,
  };
}

/** Normalize an unknown `sessionsList` reply into typed rows. */
export function liveSessionsOf(data: unknown): LiveSession[] {
  const record = asRecord(data);
  if (!record) return [];
  return asArray(record.sessions).filter(
    (s): s is LiveSession => asRecord(s) !== null,
  );
}

export function liveDataOf(data: unknown): LiveData {
  return (asRecord(data) ?? {}) as LiveData;
}
