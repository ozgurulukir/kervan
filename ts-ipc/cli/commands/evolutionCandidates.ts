/**
 * `/evolution candidates` rendering (#1053): pending skill candidates,
 * newest first, each with its source-trajectory rating. Split from
 * `evolution.ts` for the file-length ratchet.
 */
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_ORANGE,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { EvolutionCandidatesResult } from "../../protocol/payloads.js";
import type { EvolutionRpc } from "./evolution.js";

/** Render `evolution.candidates` (#1053): newest pending skill candidates with their source-trajectory rating. */
export function formatEvolutionCandidates(
  result: EvolutionCandidatesResult,
): string {
  const lines: string[] = [];
  lines.push(`\n${FG_ORANGE}${BOLD}🧭 Pending Skill Candidates${RESET}`);
  lines.push(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
  if (!result.candidates || result.candidates.length === 0) {
    lines.push(`  ${FG_YELLOW}No pending candidates.${RESET}`);
    lines.push(
      `  ${DIM}Candidates are auto-extracted from successful interactions (cap 200, oldest swept).${RESET}`,
    );
    lines.push("");
    return lines.join("\n");
  }
  for (const c of result.candidates) {
    const rating = c.rating ?? "unrated";
    lines.push(
      `  ${FG_WHITE}${c.name}${RESET}  ${FG_CYAN}${c.created_at}${RESET}  ${DIM}rating ${rating}${RESET}`,
    );
  }
  lines.push(`  ${FG_GRAY}─────────────────────────────────${RESET}`);
  lines.push(
    `  ${DIM}${result.candidates.length} shown · ${result.total} pending (cap 200, oldest swept)${RESET}`,
  );
  lines.push("");
  return lines.join("\n");
}

/** Fetch and render `evolution.candidates`. */
export async function evolutionCandidates(
  rpc: EvolutionRpc,
  limit?: number,
): Promise<string> {
  const result = await rpc.request<EvolutionCandidatesResult>(
    "evolution.candidates",
    limit != null ? { limit } : {},
  );
  return formatEvolutionCandidates(result);
}
