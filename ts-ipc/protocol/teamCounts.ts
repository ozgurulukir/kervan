/**
 * Derive list-view progress counts from a team's agent roster.
 *
 * The `teamList` wire payload (`AgentTeam`) carries no aggregate counters —
 * counts must come from `agents`, which the daemon omits entirely for
 * agent-less teams (`skip_serializing_if`), so callers pass `undefined` and
 * get zeros rather than crashes on a missing array.
 */
import type { TeamAgentSummary } from "./payloads.js";

export interface TeamProgressCounts {
  total: number;
  completed: number;
  failed: number;
}

export function teamProgressCounts(
  agents?: TeamAgentSummary[],
): TeamProgressCounts {
  const list = agents ?? [];
  return {
    total: list.length,
    completed: list.filter((a) => a.status === "completed").length,
    failed: list.filter((a) => a.status === "failed").length,
  };
}
