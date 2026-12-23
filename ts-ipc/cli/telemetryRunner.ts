/**
 * One-shot `kervan telemetry ...` CLI runner (#814, #800).
 *
 * Uses the daemon's pre-handshake `RecoveryRpc` allowlist — no session is
 * attached and no workspace is evaluated, so scripts, cron jobs, and agents
 * can audit telemetry directly without raw sqlite3.
 */
import * as fs from "node:fs";
import { IpcClient } from "../client.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";
import type {
  TelemetryEventsResult,
  TelemetryExportResult,
  TelemetrySetEnabledResult,
  TelemetryStatsResult,
  TelemetryTrendsResult,
} from "../protocol/telemetry.js";
import { isFlagLike, parsePositiveInt } from "./flagParser.js";
import {
  formatTelemetryEvents,
  formatTelemetryStats,
  formatTelemetryTrends,
  parseSinceFlag,
} from "./commands/telemetryFmt.js";

export const telemetryHelp =
  `\nkervan telemetry — query or toggle daemon telemetry (no session required)\n\n` +
  `USAGE: kervan telemetry <subcommand> [flags]\n\n` +
  `SUBCOMMANDS:\n` +
  `  status                              Show whether telemetry recording is enabled\n` +
  `  stats [--since <dur|date>]          Aggregate turn, token, cost, and error stats\n` +
  `  trends [--days N]                   Daily telemetry breakdown (default 7 days)\n` +
  `  events [--count N] [--cursor C]     Bounded DLP-scrubbed turn/health event stream\n` +
  `         [--since <dur|date>]\n` +
  `  export [--format json|csv|summary]  Export telemetry (--out <path> writes file)\n` +
  `         [--out <path>]\n` +
  `  on | off                            Enable or disable telemetry recording\n\n` +
  `FLAGS:\n` +
  `  --json                              Emit raw JSON payload\n` +
  `  -h, --help                          Show this help\n`;

export interface ParsedTelemetryArgs {
  sub: string;
  asJson: boolean;
  since?: number;
  days: number;
  count: number;
  cursor?: string;
  format: string;
  outPath?: string;
}

const VALUE_FLAGS = new Set([
  "--since",
  "--days",
  "--count",
  "--cursor",
  "--format",
  "--out",
]);

function parsePositiveIntFlag(raw: string, flag: string): number {
  const n = parsePositiveInt(raw);
  if (n === null) {
    throw new Error(
      `Invalid ${flag} value: '${raw}' (expected positive integer)`,
    );
  }
  return n;
}

export function parseTelemetryArgs(
  args: readonly string[],
): ParsedTelemetryArgs {
  let sub: string | undefined;
  let asJson = false;
  let rawSince: string | undefined;
  let days = 7;
  let count = 50;
  let cursor: string | undefined;
  let format = "json";
  let outPath: string | undefined;

  for (let i = 0; i < args.length; i++) {
    const token = args[i];
    if (token === "--json") {
      asJson = true;
      continue;
    }
    const eqIdx = token.indexOf("=");
    const flagName = eqIdx === -1 ? token : token.slice(0, eqIdx);
    if (VALUE_FLAGS.has(flagName)) {
      let val: string | undefined;
      if (eqIdx === -1) {
        const next = args[i + 1];
        if (next !== undefined && !isFlagLike(next)) {
          val = next;
          i++;
        }
      } else {
        val = token.slice(eqIdx + 1);
      }
      if (val === undefined || val === "") {
        throw new Error(`Missing value for ${flagName}`);
      }
      if (flagName === "--since") rawSince = val;
      else if (flagName === "--days")
        days = parsePositiveIntFlag(val, "--days");
      else if (flagName === "--count")
        count = parsePositiveIntFlag(val, "--count");
      else if (flagName === "--cursor") cursor = val;
      else if (flagName === "--format") format = val.toLowerCase();
      else if (flagName === "--out") outPath = val;
      continue;
    }
    if (token.startsWith("-")) {
      throw new Error(`Unknown flag: '${token}'`);
    }
    if (sub === undefined) {
      sub = token.toLowerCase();
    } else {
      throw new Error(`Unexpected argument: '${token}'`);
    }
  }

  let since: number | undefined;
  if (rawSince !== undefined) {
    const parsed = parseSinceFlag(rawSince);
    if (parsed === null) {
      throw new Error(
        `Invalid --since value: '${rawSince}' (use e.g. 24h, 7d, or ISO date)`,
      );
    }
    since = parsed;
  }

  return {
    sub: sub ?? "status",
    asJson,
    since,
    days,
    count,
    cursor,
    format,
    outPath,
  };
}

async function withDaemon<T>(
  fn: (client: IpcClient) => Promise<T>,
): Promise<T | null> {
  const socketPath = resolveDaemonConnectPath(process.cwd());
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("No running daemon found. Start one with: kervan");
    return null;
  }
  const client = new IpcClient({ requestTimeoutMs: 10_000 });
  try {
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("No running daemon found. Start one with: kervan");
      return null;
    }
    return await fn(client);
  } finally {
    client.disconnect();
  }
}

export async function runTelemetryCommand(args: string[]): Promise<number> {
  let parsed: ParsedTelemetryArgs;
  try {
    parsed = parseTelemetryArgs(args);
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    return 2;
  }

  const valid = ["status", "stats", "trends", "events", "export", "on", "off"];
  if (!valid.includes(parsed.sub)) {
    console.error(
      `unknown telemetry subcommand: '${parsed.sub}'\n${telemetryHelp}`,
    );
    return 2;
  }

  const { sub, asJson, since, days, count, cursor, format, outPath } = parsed;
  try {
    if (sub === "on" || sub === "off") {
      const res = await withDaemon((c) =>
        c.request<TelemetrySetEnabledResult>("telemetry.setEnabled", {
          enabled: sub === "on",
        }),
      );
      if (!res) return 1;
      if (asJson) console.log(JSON.stringify(res, null, 2));
      else console.log(`Telemetry ${res.enabled ? "enabled" : "disabled"}.`);
      return 0;
    }

    if (sub === "status" || sub === "stats") {
      const res = await withDaemon((c) =>
        c.request<TelemetryStatsResult>(
          "telemetryStats",
          since !== undefined ? { since } : undefined,
        ),
      );
      if (!res) return 1;
      if (asJson) console.log(JSON.stringify(res, null, 2));
      else if (sub === "status") {
        console.log(
          `Telemetry recording: ${res.enabled ? "on" : "off"} (${res.total_turns} turns recorded)`,
        );
      } else {
        console.log(formatTelemetryStats(res));
      }
      return 0;
    }

    if (sub === "trends") {
      const res = await withDaemon((c) =>
        c.request<TelemetryTrendsResult>("telemetryTrends", { days }),
      );
      if (!res) return 1;
      if (asJson) console.log(JSON.stringify(res, null, 2));
      else console.log(formatTelemetryTrends(res));
      return 0;
    }

    if (sub === "events") {
      const res = await withDaemon((c) =>
        c.request<TelemetryEventsResult>("telemetryEvents", {
          count,
          ...(cursor ? { cursor } : {}),
          ...(since !== undefined ? { since } : {}),
        }),
      );
      if (!res) return 1;
      if (asJson) console.log(JSON.stringify(res, null, 2));
      else console.log(formatTelemetryEvents(res));
      return 0;
    }

    const res = await withDaemon((c) =>
      c.request<TelemetryExportResult>("telemetryExport", { format }),
    );
    if (!res) return 1;
    if (outPath) {
      fs.writeFileSync(outPath, res.data, "utf8");
      if (asJson)
        console.log(
          JSON.stringify({ format: res.format, out: outPath }, null, 2),
        );
      else console.log(`Exported telemetry (${res.format}) to ${outPath}`);
    } else if (asJson) {
      console.log(JSON.stringify(res, null, 2));
    } else {
      console.log(res.data);
    }
    return 0;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error(`Failed to query telemetry: ${message}`);
    return 1;
  }
}
