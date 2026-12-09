/**
 * `/project list` rendering — extracted from project.ts (#788).
 *
 * The command parses and dispatches; this is the one part of it that is pure
 * presentation, and the part that grew when the registry learned to say that a
 * directory is gone. Keeping it here leaves the command under its file-length
 * ratchet without changing what it does.
 */
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GREEN,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import { timeSince } from "../timeSince.js";
import type { ProjectSummary } from "../../protocol/payloads.js";

/**
 * One row of `/project list`. A registered project the daemon cannot open cannot be
 * focused or inspected either, so the badge says so here rather than letting the
 * next tab die on it (#788).
 */
export function printProjectRow(p: ProjectSummary, idx: number): void {
  const name = p.name || p.id;
  const last = p.last_accessed ? timeSince(p.last_accessed) : "never";
  const activeTeams = p.active_teams || [];

  let badge = `${FG_GREEN}🟢 Idle${RESET}`;
  if (activeTeams.length > 0) {
    const teamIds = activeTeams.map((t) => t.id).join(", ");
    badge = `${FG_CYAN}${BOLD}⏳ Active Team (${teamIds})${RESET}`;
  }
  if (p.exists === false) badge += ` ${FG_RED}⚠ not openable${RESET}`;

  console.log(
    `  ${FG_YELLOW}${`${idx + 1}.`.padEnd(3)}${RESET} ${FG_WHITE}${BOLD}${name}${RESET} — ${badge} ${DIM}(${last})${RESET}`,
  );
  console.log(`      ${DIM}ID:${RESET}   ${FG_CYAN}${p.id}${RESET}`);
  console.log(`      ${DIM}Path:${RESET} ${DIM}${p.cwd}${RESET}`);
  if (p.description) {
    console.log(`      ${DIM}Desc:${RESET} ${p.description}`);
  }
  console.log();
}

/**
 * The count that makes 24 dead rows read as a problem rather than as noise.
 *
 * Same words as the chat surfaces (`gateway/commands/projects.ts`), pluralised the
 * same way. "Cannot be opened from this host" is the claim the daemon can actually
 * support: it covers a gone directory, a path that is not one, and a permission or
 * I/O error, which `exists: false` deliberately does not distinguish.
 */
export function printUnopenableWorkspaces(projects: ProjectSummary[]): void {
  const unopenable = projects.filter((p) => p.exists === false).length;
  if (unopenable === 0) return;
  const workspaces = projects.length === 1 ? "workspace" : "workspaces";
  console.log(
    `  ${FG_RED}⚠${RESET} ${DIM}${unopenable} of ${projects.length} registered ${workspaces} cannot be opened from this host.${RESET}\n`,
  );
}
