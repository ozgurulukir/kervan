/**
 * /evolution — trajectory attribution (#382).
 *
 * The daemon records every run into `trajectories.jsonl`; since #382 a record
 * also carries `agent_label` / `team_id` / `session_id` / `task_id`. This
 * command is the only surface that answers the question the attribution
 * exists for: *did a given team/agent run actually happen, and how did it
 * go?* It is a thin renderer over three RPCs:
 *
 *   evolution.stats              → TrajectoryStats  (aggregate, read-only)
 *   evolution.candidates {limit} → pending skill candidates (#1053)
 *   evolution.export { path }    → writes the training JSONL
 *
 * No aggregation and no row building happen here: `evolution.stats` counts
 * server-side and `evolution.export` reuses `export_training_data`, so the
 * redaction logic stays in exactly one place (the Rust engine).
 */
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type {
  EvolutionExportResult,
  EvolutionStatsResult,
  TelemetryStatsResult,
} from "../../protocol/payloads.js";
import type { CliCommand, CliContext } from "../types.js";
import { isFlagLike, splitFlagEq } from "../flagParser.js";
import { formatPromiseNudges } from "./telemetryFmt.js";
import { evolutionCandidates } from "./evolutionCandidates.js";

export {
  evolutionCandidates,
  formatEvolutionCandidates,
} from "./evolutionCandidates.js";

/** The two RPCs this command needs — narrowed so tests need no IpcClient. */
export interface EvolutionRpc {
  request<T = any>(method: string, params?: unknown): Promise<T>;
}

export type EvolutionInvocation =
  | { sub: "stats"; json: boolean }
  | { sub: "export"; path: string }
  | { sub: "candidates"; limit?: number }
  | { sub: "help" }
  | { sub: "error"; message: string };

/**
 * Parse `/evolution [stats [--json] | export --out <path>]`.
 *
 * Pure: no I/O, so the argument grammar is unit-testable on its own. An
 * unknown subcommand is an `error` (not a silent fall-through to stats —
 * a typo must not look like an empty store).
 */
export function parseEvolutionArgs(args: string): EvolutionInvocation {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = (parts[0] ?? "stats").toLowerCase();
  const rest = parts.slice(1);
  const error = (message: string) => ({ sub: "error" as const, message });
  if (["help", "-h", "--help"].includes(sub)) return { sub: "help" };

  if (sub === "stats") {
    for (const part of rest) {
      const [flag, inline] = splitFlagEq(part);
      if (flag !== "--json" || inline !== undefined)
        return error(`unknown flag '${part}'`);
    }
    return { sub: "stats", json: rest.includes("--json") };
  }

  if (sub === "candidates") {
    let limit: number | undefined;
    for (let i = 0; i < rest.length; i++) {
      const [flag, inline] = splitFlagEq(rest[i]);
      if (flag !== "--limit") return error(`unknown flag '${rest[i]}'`);
      // Strict digits only (#1071); finite oversize values clamp to the
      // 200-file cap before any safe-integer rejection, so 1e20 clamps
      // instead of erroring. Non-numeric values still error.
      const raw = inline ?? rest[++i] ?? "";
      const n = /^\d+$/.test(raw) ? Number.parseInt(raw, 10) : NaN;
      if (!Number.isFinite(n) || n <= 0)
        return error("candidates --limit needs a positive number");
      limit = Math.min(n, 200);
    }
    return { sub: "candidates", ...(limit !== undefined ? { limit } : {}) };
  }
  if (sub === "export") {
    let path: string | undefined;
    for (let i = 0; i < rest.length; i++) {
      const [flag, inline] = splitFlagEq(rest[i]);
      if (flag === "--out" || flag === "-o") {
        const value = inline ?? rest[++i];
        // Inline `=` values are explicit and accepted even when flag-like
        // (`--out=-h`), matching the Rust/telemetry parsers; the space form
        // must not swallow the next flag as its value.
        if (!value || (inline === undefined && isFlagLike(value)))
          return error("export needs a destination");
        if (path !== undefined)
          return error(`unexpected argument '${rest[i]}'`);
        path = value;
      } else if (isFlagLike(rest[i])) {
        return error(`unknown flag '${rest[i]}'`);
      } else {
        if (path !== undefined)
          return error(`unexpected argument '${rest[i]}'`);
        path = rest[i];
      }
    }
    if (!path) return error("export needs a destination");
    return { sub: "export", path };
  }
  return error(
    `unknown subcommand '${parts[0]}' — use /evolution [stats|candidates|export]`,
  );
}

/** Human byte count (1024-based, one decimal above a KiB). */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ["KiB", "MiB", "GiB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${units[unit]}`;
}

/** `key count, key count` — BTreeMap order from the daemon is preserved. */
function renderCounts(counts: Record<string, number> | undefined): string {
  const entries = Object.entries(counts ?? {});
  if (entries.length === 0) return "—";
  return entries.map(([key, n]) => `${key} ${n}`).join(", ");
}

/**
 * Render `evolution.stats` for the terminal. Pure: the aggregation is the
 * daemon's, this only lays it out. An empty store renders as an explicit
 * sentence, not a zero-filled table — "no records" is the interesting fact.
 */
export function formatEvolutionStats(stats: EvolutionStatsResult): string {
  const lines: string[] = [];
  lines.push(`\n${FG_ORANGE}${BOLD}🧭 Trajectory Attribution${RESET}`);

  if (!stats || stats.total === 0) {
    lines.push(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
    lines.push(`  ${FG_YELLOW}No trajectories recorded yet.${RESET}`);
    lines.push(
      `  ${DIM}Records appear after a session, team run or background task completes.${RESET}`,
    );
    if (stats?.unparsable_lines > 0) {
      lines.push(
        `  ${FG_RED}${stats.unparsable_lines} unparsable line(s) in the store${RESET}`,
      );
    }
    lines.push("");
    return lines.join("\n");
  }

  const ratedPct = stats.rated_pct.toFixed(1);
  lines.push(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
  lines.push(
    `  ${FG_WHITE}Records:${RESET}      ${FG_CYAN}${stats.total}${RESET} ${DIM}(rated ${stats.rated}, ${ratedPct}%)${RESET}`,
  );
  lines.push(
    `  ${FG_WHITE}Store:${RESET}        ${formatBytes(stats.bytes_on_disk)}`,
  );
  lines.push(
    `  ${FG_WHITE}Window:${RESET}       ${DIM}${stats.oldest_timestamp ?? "?"} → ${stats.newest_timestamp ?? "?"}${RESET}`,
  );
  lines.push(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
  lines.push(
    `  ${FG_WHITE}By outcome:${RESET}   ${renderCounts(stats.by_outcome)}`,
  );
  lines.push(
    `  ${FG_WHITE}By agent:${RESET}     ${renderCounts(stats.by_agent_label)}`,
  );
  lines.push(
    `  ${FG_WHITE}By team:${RESET}      ${renderCounts(stats.by_team_id)}`,
  );
  lines.push(
    `  ${FG_WHITE}By session:${RESET}   ${renderCounts(stats.by_session_id)}`,
  );
  if (stats.unparsable_lines > 0) {
    lines.push(
      `  ${FG_RED}Unparsable:${RESET}   ${stats.unparsable_lines} line(s) skipped${RESET}`,
    );
  }
  // Unattributed records are the pre-#382 backlog; naming the size makes the
  // "is new attribution landing?" question answerable at a glance.
  const attributed = Object.values(stats.by_session_id ?? {}).reduce(
    (a, b) => a + b,
    0,
  );
  const unattributed = Math.max(0, stats.total - attributed);
  lines.push(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
  lines.push(
    `  ${DIM}attributed ${stats.total - unattributed}/${stats.total} · unattributed ${unattributed} (pre-#382 records)${RESET}`,
  );
  lines.push("");
  return lines.join("\n");
}

/** Render the `evolution.export` acknowledgement. */
export function formatEvolutionExport(result: EvolutionExportResult): string {
  return (
    `\n${FG_GREEN}${BOLD}✓ Exported training data${RESET}\n` +
    `  ${FG_WHITE}Path:${RESET}  ${result.path}\n` +
    `  ${FG_WHITE}Rows:${RESET}  ${result.rows} ${DIM}(${result.rated_rows} rated)${RESET}\n`
  );
}

/**
 * Fetch and render `evolution.stats`. The rendered string is returned rather
 * than printed so both the REPL command and the one-shot `kervan evolution`
 * path share exactly one layout.
 */
export async function evolutionStats(
  rpc: EvolutionRpc,
  opts: { json?: boolean } = {},
): Promise<string> {
  const stats = await rpc.request<EvolutionStatsResult>("evolution.stats");
  if (opts.json) return JSON.stringify(stats, null, 2);
  const text = formatEvolutionStats(stats);
  // Promise-guard measurement (#1058 acceptance 3): `/evolution stats`
  // also shows nudge counts by trigger and the retry-tool rate, from
  // `telemetryStats`. Best-effort — a telemetry failure omits the block
  // instead of failing the command.
  try {
    const tel = await rpc.request<TelemetryStatsResult>("telemetryStats");
    return `${text}\n${formatPromiseNudges(tel).join("\n")}\n`;
  } catch {
    return text;
  }
}

/** Write the training JSONL to `path` and render the counts. */
export async function evolutionExport(
  rpc: EvolutionRpc,
  path: string,
): Promise<string> {
  const result = await rpc.request<EvolutionExportResult>("evolution.export", {
    path,
  });
  return formatEvolutionExport(result);
}

export const evolutionHelp =
  `\n${FG_ORANGE}${BOLD}Kervan — trajectory attribution${RESET}\n\n` +
  `${BOLD}USAGE:${RESET}\n` +
  `  /evolution stats [--json]     Aggregate the trajectory store by outcome/agent/team/session\n` +
  `  /evolution candidates [--limit N]  List pending skill candidates (newest first)\n` +
  `  /evolution export --out <p>   Write the (redacted) training JSONL to <p>\n`;

export const evolutionCommand: CliCommand = {
  name: "/evolution",
  section: "Session & Info",
  description:
    "Trajectory attribution: /evolution [stats [--json]|candidates [--limit N]|export --out <path>]",
  usage:
    "/evolution [stats [--json]|candidates [--limit N]|export --out <path>]",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const invocation = parseEvolutionArgs(args);
    switch (invocation.sub) {
      case "help":
        console.log(evolutionHelp);
        break;
      case "error":
        console.log(`\n${FG_YELLOW}${invocation.message}${RESET}\n`);
        break;
      case "stats":
        try {
          console.log(
            await evolutionStats(ctx.client, { json: invocation.json }),
          );
        } catch (err: any) {
          console.error(
            `${FG_RED}Failed to read trajectory stats: ${err?.message || err}${RESET}\n`,
          );
        }
        break;
      case "export":
        try {
          console.log(await evolutionExport(ctx.client, invocation.path));
        } catch (err: any) {
          console.error(
            `${FG_RED}Failed to export training data: ${err?.message || err}${RESET}\n`,
          );
        }
        break;
      case "candidates":
        try {
          console.log(await evolutionCandidates(ctx.client, invocation.limit));
        } catch (err: any) {
          console.error(
            `${FG_RED}Failed to list skill candidates: ${err?.message || err}${RESET}\n`,
          );
        }
        break;
    }
    ctx.rl.prompt();
  },
};

export const evolutionCommands: CliCommand[] = [evolutionCommand];
