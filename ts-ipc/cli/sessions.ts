/**
 * `kervan sessions [--json]`: read-only snapshot of live daemon sessions (#776).
 *
 * The RPC is post-handshake by design — its rows carry per-session cwd/model —
 * so this command opens a short IPC connection but never a chat turn or a
 * model call. The pre-handshake aggregate view is the separate `health` RPC.
 */
import * as fs from "node:fs";
import { IpcClient } from "../client.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";
import type { SessionsListResult } from "../protocol/payloads.js";

/** Render the snapshot as a compact, fixed-width table. Pure for testing. */
export function formatSessions(data: SessionsListResult): string {
  // The retention counters are reported, never silent: a shrunken registry is
  // an explained registry (#805).
  const pruned =
    data.pruned_total > 0
      ? `, ${data.pruned_total} pruned${data.last_prune_at ? ` (last ${data.last_prune_at})` : ""}`
      : "";
  const lines = [
    `Sessions: ${data.live_sessions} live, ${data.attached_clients} clients attached (uptime ${data.uptime_s}s)${pruned}`,
  ];
  if (data.sessions.length === 0) {
    lines.push("  (no sessions)");
  } else {
    lines.push(
      "  SESSION                KIND         CLIENTS  BUSY  LAST ACTIVE        CWD / MODEL",
    );
    for (const row of data.sessions) {
      lines.push(
        `  ${row.session_id.padEnd(21)} ${row.kind.padEnd(11)} ${String(row.attached_clients).padEnd(7)} ${(row.turn_busy ? "yes" : "no").padEnd(5)} ${row.last_active_at.padEnd(18)} ${row.cwd}${row.model ? ` (${row.model})` : ""}`,
      );
    }
  }
  if (data.truncated) {
    lines.push(`  ${data.persisted_hidden} older persisted sessions not shown`);
  }
  return lines.join("\n");
}

export async function runSessionsCommand(args: string[]): Promise<number> {
  const asJson = args.includes("--json");
  const socketPath = resolveDaemonConnectPath(process.cwd());
  // POSIX: stat the socket file. win32: named pipes cannot be stat'ed, so the
  // connect itself reports absence.
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("No running daemon found. Start one with: kervan");
    return 1;
  }
  const client = new IpcClient({ requestTimeoutMs: 10_000 });
  let data: SessionsListResult;
  try {
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("No running daemon found. Start one with: kervan");
      return 1;
    }
    await client.request("initialize", {
      cwd: process.cwd(),
      settings: {},
      protocol_version: "1",
      shared_session_id: "default",
    });
    data = await client.request<SessionsListResult>("sessionsList", {});
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error(`Failed to query daemon sessions: ${message}`);
    return 1;
  } finally {
    client.disconnect();
  }
  if (asJson) console.log(JSON.stringify(data, null, 2));
  else console.log(formatSessions(data));
  return 0;
}
