/**
 * `kervan sessions [--json]`: read-only snapshot of live daemon sessions (#776, #803, #804).
 */
import * as fs from "node:fs";
import { IpcClient } from "../client.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";
import type {
  SessionsListEntry,
  SessionsListResult,
} from "../protocol/payloads.js";

function formatUsageCol(row: SessionsListEntry): string {
  const inTok = row.tokens_in ?? null;
  const outTok = row.tokens_out ?? null;
  const cost = row.cost_usd ?? null;
  if (inTok === null && outTok === null && cost === null) {
    return "-";
  }
  const totalTok = (inTok ?? 0) + (outTok ?? 0);
  const tokStr =
    totalTok >= 1000 ? `${(totalTok / 1000).toFixed(1)}K` : String(totalTok);
  return `${tokStr}/$${(cost ?? 0).toFixed(2)}`;
}

/** Tool names are model-supplied; strip control characters before printing. */
function sanitizeToolName(name: string): string {
  return name.replace(/[\u0000-\u001f\u007f]+/g, " ").trim();
}

function formatToolCol(row: SessionsListEntry): string {
  if (!row.current_tool) return "-";
  const elapsed =
    row.current_tool_elapsed_ms != null
      ? ` ${Math.floor(row.current_tool_elapsed_ms / 1000)}s`
      : "";
  return `${sanitizeToolName(row.current_tool)}${elapsed}${row.tool_overdue ? "!" : ""}`;
}

/** Render the snapshot as a compact, fixed-width table. Pure for testing. */
export function formatSessions(data: SessionsListResult): string {
  const pruned =
    data.pruned_total > 0
      ? `, ${data.pruned_total} pruned${data.last_prune_at ? ` (last ${data.last_prune_at})` : ""}`
      : "";
  // `stalled_sessions` comes from the daemon and now counts only genuine model
  // silence; an overdue tool is a separate axis (#850).
  const stalled =
    (data.stalled_sessions ?? 0) > 0
      ? `, ${data.stalled_sessions} stalled`
      : "";
  const overdue = data.sessions.filter(
    (row) => row.turn_busy && row.tool_overdue,
  ).length;
  const overdueLabel = overdue > 0 ? `, ${overdue} tool overdue` : "";
  const showTool = data.sessions.some((row) => row.turn_busy);
  const lines = [
    `Sessions: ${data.live_sessions} live, ${data.attached_clients} clients attached (uptime ${data.uptime_s}s)${stalled}${overdueLabel}${pruned}`,
  ];
  if (data.sessions.length === 0) {
    lines.push("  (no sessions)");
  } else {
    // Keep the historical idle header byte-for-byte; the TOOL column is
    // spliced in only when a session is busy (#844).
    const header =
      "  SESSION                KIND         CLIENTS  BUSY      " +
      (showTool ? "TOOL         " : "") +
      "USAGE       LAST ACTIVE        CWD / MODEL";
    lines.push(header);
    for (const row of data.sessions) {
      const busyLabel = row.turn_stalled
        ? "stalled"
        : row.turn_busy
          ? "yes"
          : "no";
      const cells = [
        row.session_id.padEnd(21),
        row.kind.padEnd(11),
        String(row.attached_clients).padEnd(7),
        busyLabel.padEnd(8),
      ];
      if (showTool) cells.push(formatToolCol(row).padEnd(12));
      cells.push(
        formatUsageCol(row).padEnd(10),
        row.last_active_at.padEnd(18),
        `${row.cwd}${row.model ? ` (${row.model})` : ""}`,
      );
      lines.push(`  ${cells.join(" ")}`);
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
