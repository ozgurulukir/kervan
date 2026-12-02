/**
 * `kervan status [--json]`: the daemon's own health, including whether the
 * *previous* process crashed (#807).
 *
 * Unlike `kervan sessions` this sends `health` **before** `initialize`: the
 * daemon serves that one RPC through its recovery allowlist, so it answers even
 * when a session handshake is wedged. That is exactly the moment an operator
 * wants to know whether the daemon died and of what — the crash artifacts the
 * panic hook writes are read back at startup, summarised here, and never
 * deleted.
 */
import * as fs from "node:fs";
import { IpcClient } from "../client.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";
import type { HealthResult } from "../protocol/payloads.js";

/** Render an uptime in the largest useful unit. Pure for testing. */
export function formatUptime(seconds: number): string {
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)}h`;
  return `${Math.floor(seconds / 86_400)}d`;
}

/**
 * One line, no control characters. The daemon already caps the crash fields,
 * but this is the display boundary: a hand-edited artifact must not be able to
 * forge extra report lines in an operator's terminal.
 */
function oneLine(value: string): string {
  // Cut at the first control character, matching the daemon's `clean`: a bare
  // CR, an ESC sequence or a U+2028 separator must not repaint the terminal.
  // Strip Unicode format controls (`Cf` bidi overrides/isolates, zero-width
  // joiners/spaces) before trimming so leading ZWSP cannot conceal a leading
  // control character (#821).
  const stripped = value.replace(/[\u180e\p{Cf}]/gu, "");
  let out = "";
  for (const ch of stripped.trimStart()) {
    const code = ch.codePointAt(0) ?? 0;
    if (
      code <= 0x1f ||
      (code >= 0x7f && code <= 0x9f) ||
      code === 0x2028 ||
      code === 0x2029
    ) {
      break;
    }
    out += ch;
  }
  return out.trim();
}

/** Render the health payload as a short operator report. Pure for testing. */
export function formatStatus(data: HealthResult): string {
  const lines = [
    `Daemon: up ${formatUptime(data.uptime_s)} · v${oneLine(data.version)} · ${data.live_sessions} sessions live, ${data.attached_clients} clients attached`,
  ];
  if (data.pruned_total > 0) {
    lines.push(
      `Retention: ${data.pruned_total} archived${data.last_prune_at ? ` (last ${oneLine(data.last_prune_at)})` : ""}`,
    );
  }
  // A daemon that predates #807 serves `health` without the crash keys at all.
  // That is not the same claim as `last_crash: null` ("nothing crashed").
  if (!("last_crash" in data)) {
    lines.push(
      "Last crash: not reported by this daemon (predates crash reporting)",
    );
  } else if (data.last_crash) {
    const crash = data.last_crash;
    const trunc = data.scan_truncated ? " (scan truncated)" : "";
    lines.push(
      `Last crash: ${oneLine(crash.timestamp)} · pid ${crash.pid} · v${oneLine(crash.version)} — ${oneLine(crash.message)}`,
      `  ${data.crash_artifacts} crash artifact(s) on disk${trunc}`,
    );
  } else if (data.scan_truncated) {
    lines.push(
      "Last crash: none in scanned entries (scan truncated — inspect crash directory)",
    );
  } else {
    lines.push("Last crash: none on record");
  }
  return lines.join("\n");
}

export async function runStatusCommand(args: string[]): Promise<number> {
  const asJson = args.includes("--json");
  const socketPath = resolveDaemonConnectPath(process.cwd());
  // POSIX: stat the socket file. win32: named pipes cannot be stat'ed, so the
  // connect itself reports absence.
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("No running daemon found. Start one with: kervan");
    return 1;
  }
  const client = new IpcClient({ requestTimeoutMs: 10_000 });
  let data: HealthResult;
  try {
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("No running daemon found. Start one with: kervan");
      return 1;
    }
    // Deliberately no `initialize`: `health` is pre-handshake by design (#777).
    data = await client.request<HealthResult>("health", {});
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error(`Failed to query daemon status: ${message}`);
    return 1;
  } finally {
    client.disconnect();
  }
  if (asJson) console.log(JSON.stringify(data, null, 2));
  else console.log(formatStatus(data));
  return 0;
}
