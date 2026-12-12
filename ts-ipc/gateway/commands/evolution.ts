import type { ChannelFormatter } from "../formatters/index.js";
import type { IpcTarget } from "../commandBridge.js";

/** Keyed-only receiver (#1005): params drift fails typecheck. */
export type EvolutionRpcClient = IpcTarget;

/**
 * Gateway `/evolution` (#1053): the operator surface for pending
 * skill candidates. Compact list — name, created, source rating —
 * newest first, bounded by `--limit` (default 20, daemon cap 200).
 */
export async function handleGatewayEvolution(
  args: string,
  client: EvolutionRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = (parts[0] ?? "candidates").toLowerCase();

  if (sub !== "candidates") {
    return formatError(
      "Unknown /evolution subcommand",
      `Usage: ${fmt.code("/evolution candidates [--limit N]")} — list pending skill candidates.`,
    );
  }

  let limit: number | undefined;
  const limitIdx = parts.findIndex((p) => p === "--limit");
  if (limitIdx >= 0) {
    const n = Number.parseInt(parts[limitIdx + 1] ?? "", 10);
    if (!Number.isFinite(n) || n <= 0) {
      return formatError(
        "Invalid --limit",
        `Usage: ${fmt.code("/evolution candidates [--limit N]")} — N must be a positive number.`,
      );
    }
    limit = n;
  }

  try {
    const result = await client.request(
      "evolution.candidates",
      limit != null ? { limit } : {},
    );
    const candidates = result?.candidates ?? [];
    if (candidates.length === 0) {
      return "🧭 No pending skill candidates.";
    }
    let out = `🧭 ${fmt.bold("Pending Skill Candidates")} (${result.total} pending, cap 200)\n\n`;
    for (const c of candidates) {
      out += `• ${fmt.code(c.name)} — ${c.created_at} · rating ${c.rating ?? "unrated"}\n`;
    }
    return fmt.truncate(out.trimEnd());
  } catch (err) {
    return formatError(
      "Could not list skill candidates",
      err instanceof Error ? err.message : String(err),
    );
  }
}
