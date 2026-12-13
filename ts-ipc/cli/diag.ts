/**
 * `kervan diag [--json] [--timeout <ms>]`: pre-handshake daemon diagnostic probe
 * with a strict response deadline and local runtime facts (#806).
 */
import * as fs from "node:fs";
import * as os from "node:os";
import { IpcClient } from "../client.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";
import type { HealthResult, ProcessStats } from "../protocol/payloads.js";
import { MAX_TIMEOUT_MS } from "../gateway/turnSessionTypes.js";
import { formatUptime } from "./status.js";

const DEFAULT_TIMEOUT_MS = 2500;

export interface DiagReport {
  health: HealthResult;
  local: {
    platform: string;
    arch: string;
    pid: number;
    socket: string;
  };
}

function sanitizeLine(s: string): string {
  return s.replace(/[\r\n\t\x00-\x1f\x7f]+/g, " ").trim();
}

export function parseDiagTimeout(args: readonly string[]): number | null {
  for (let i = 0; i < args.length; i++) {
    const t = args[i];
    if (t === "--timeout" || t.startsWith("--timeout=")) {
      const raw =
        t === "--timeout" ? args[i + 1] : t.slice("--timeout=".length);
      if (!raw || !/^\d+$/.test(raw)) return null;
      const ms = Number(raw);
      if (!Number.isFinite(ms) || ms < 1 || ms > MAX_TIMEOUT_MS) return null;
      return ms;
    }
  }
  return DEFAULT_TIMEOUT_MS;
}

function formatProcessLine(p?: ProcessStats): string | null {
  if (!p) return null;
  const parts: string[] = [];
  if (p.rss_bytes !== null)
    parts.push(`rss ${(p.rss_bytes / (1024 * 1024)).toFixed(1)}MiB`);
  if (p.cpu_secs !== null) {
    const pct = p.cpu_pct != null ? ` (${p.cpu_pct.toFixed(1)}%)` : "";
    parts.push(`cpu ${p.cpu_secs.toFixed(1)}s${pct}`);
  }
  if (p.open_fds !== null) parts.push(`fds ${p.open_fds}`);
  if (p.threads !== null) parts.push(`threads ${p.threads}`);
  if (p.loop_lag_p99_ms != null) parts.push(`lag p99 ${p.loop_lag_p99_ms}ms`);
  if (p.runtime_starved !== undefined || p.loop_lag_p99_ms != null) {
    parts.push(`starved ${p.runtime_starved === true ? "yes" : "no"}`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function formatDiagReport(report: DiagReport): string {
  const { health, local } = report;
  const lines = [
    `Daemon: up ${formatUptime(health.uptime_s)} · v${sanitizeLine(health.version)} · ${health.live_sessions} sessions live, ${health.attached_clients} clients attached`,
  ];
  if ((health.stalled_sessions ?? 0) > 0) {
    lines.push(`Stalled sessions: ${health.stalled_sessions}`);
  }
  const proc = formatProcessLine(health.process);
  if (proc) lines.push(`Process: ${proc}`);
  if (health.recent_stalls && health.recent_stalls.length > 0) {
    const latest = health.recent_stalls[0];
    const modelPart = latest.model
      ? ` · model ${sanitizeLine(latest.model)}`
      : "";
    lines.push(
      `Latest stall: ${sanitizeLine(latest.timestamp)} · ${sanitizeLine(latest.session_id)} (${latest.stalled_secs}s model silence)${modelPart}`,
    );
  }
  if (health.session_models && health.session_models.length > 0) {
    for (const s of health.session_models) {
      lines.push(
        `Session: ${sanitizeLine(s.session_id)} (${sanitizeLine(s.kind)}) · model ${sanitizeLine(s.model)}${s.turn_busy ? " · busy" : ""}`,
      );
    }
  }
  if (health.last_crash) {
    lines.push(
      `Last crash: ${sanitizeLine(health.last_crash.timestamp)} · pid ${health.last_crash.pid} — ${sanitizeLine(health.last_crash.message)}`,
    );
  }
  // The daemon pid comes from the health payload; the probe's own pid is
  // labelled separately so an operator never mistakes the CLI for the daemon
  // (#863).
  const daemonPid = health.process?.pid;
  lines.push(
    `Local: ${local.platform}/${local.arch} · daemon pid ${daemonPid ?? "unknown"} · cli pid ${local.pid} · socket ${local.socket}`,
  );
  return lines.join("\n");
}

export async function runDiagCommand(args: string[]): Promise<number> {
  const timeoutMs = parseDiagTimeout(args);
  if (timeoutMs === null) {
    console.error(
      "Invalid --timeout value (expected positive integer milliseconds)",
    );
    return 2;
  }
  const asJson = args.includes("--json");
  const socketPath = resolveDaemonConnectPath(process.cwd());
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("No running daemon found. Start one with: kervan");
    return 1;
  }

  const client = new IpcClient({ requestTimeoutMs: timeoutMs });
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const probe = async (): Promise<HealthResult> => {
      if (!(await connectUntilClosed(client, socketPath))) {
        throw new Error("No running daemon found. Start one with: kervan");
      }
      return await client.request<HealthResult>("health", {});
    };
    const health = await Promise.race([
      probe(),
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () =>
            reject(
              new Error(
                `Daemon did not answer within ${timeoutMs}ms (socket may be wedged)`,
              ),
            ),
          timeoutMs,
        );
      }),
    ]);
    const report: DiagReport = {
      health,
      local: {
        platform: process.platform,
        arch: os.arch(),
        pid: process.pid,
        socket: socketPath,
      },
    };
    if (asJson) console.log(JSON.stringify(report, null, 2));
    else console.log(formatDiagReport(report));
    return 0;
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    console.error(`Daemon diagnostic probe failed: ${msg}`);
    return 1;
  } finally {
    if (timer !== undefined) clearTimeout(timer);
    client.disconnect();
  }
}
