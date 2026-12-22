/**
 * Registered-projects sidebar model (#1239, successor of
 * `projectsPanel.js` #788/#868/#869).
 *
 * A row is a promise that a tab can open: a missing workspace
 * (`exists === false`) is labelled, `aria-disabled`, and given no
 * click handler. Mutations deliberately stay on the slash-command
 * bridge (`/projects remove|new|prune`) rather than a new RPC
 * allowlist entry, exactly as the legacy panel did — the command
 * builders here are the whole contract.
 */
import { asArray, asRecord, textOf } from "./model";
import { gateOffLine, type ProjectTrustSource } from "./projectsTrust";

export interface ProjectEntry extends ProjectTrustSource {
  id?: unknown;
  cwd?: unknown;
  description?: unknown;
  exists?: unknown;
  active_teams?: unknown;
}

export interface ProjectRowModel {
  /** Registry id (removal is by id, never by index). */
  id: string;
  name: string;
  cwd: string;
  shortenedCwd: string;
  isActive: boolean;
  /** Daemon answered `exists === false`: gone, not a dir, or unreachable. */
  isMissing: boolean;
  removeBlocked: boolean;
  removeTitle: string;
  removeLabel: string;
}

export interface ProjectsPartition {
  live: ProjectEntry[];
  dead: ProjectEntry[];
  gateOff: string | null;
}

/** `…/last/27/chars` — a path that fits a sidebar row without hiding the tail. */
export function shortenPath(cwd: string): string {
  return cwd.length > 28 ? "\u2026" + cwd.slice(-27) : cwd;
}

/** Quote an argument the slash bridge would otherwise split on whitespace. */
export function quoteArg(value: string): string {
  if (!/\s/.test(value) && !value.startsWith("-")) return value;
  const quote = value.includes('"') ? "'" : '"';
  return quote + value + quote;
}

/** Is the pinned Home HQ entry the tab on screen? */
export function homeIsActive(
  activeTab: string | null | undefined,
  activeTabSessionId?: string | null,
): boolean {
  return (
    activeTab === "__home__" ||
    activeTab === "__default__" ||
    activeTabSessionId === "home"
  );
}

export function projectRowModel(
  project: ProjectEntry,
  activeTab: string | null | undefined,
): ProjectRowModel {
  // `cwd` is the only row field a malformed reply could omit, and it is
  // used three times below: a throw here would take the whole sidebar.
  const cwd = textOf(project.cwd);
  const id = textOf(project.id);
  const name = textOf(project.description, id);
  const isMissing = project.exists === false;
  const removeBlocked =
    Array.isArray(project.active_teams) && project.active_teams.length > 0;
  return {
    id,
    name,
    cwd,
    shortenedCwd: shortenPath(cwd),
    isActive: cwd !== "" && cwd === activeTab,
    isMissing,
    removeBlocked,
    removeTitle: removeBlocked
      ? "Cannot remove: an active team run uses this workspace"
      : "Remove from registry (the directory is not touched)",
    removeLabel: "Remove " + name + " from the registry",
  };
}

/**
 * Split the registry for rendering: the pinned `home` entry is
 * rendered separately (never twice), openable rows first, dead rows
 * collapsed behind one summary row (derived from `exists`, never a
 * stored flag — nothing migrates).
 */
export function partitionProjects(
  projects: readonly ProjectEntry[] | null | undefined,
): ProjectsPartition {
  const live: ProjectEntry[] = [];
  const dead: ProjectEntry[] = [];
  for (const p of projects ?? []) {
    if (!asRecord(p) || p.id === "home") continue;
    (p.exists === false ? dead : live).push(p);
  }
  return { live, dead, gateOff: gateOffLine(projects) };
}

/** `/projects remove <id>` — by registry id, never by row index. */
export function removeCommand(project: ProjectEntry): string {
  return "/projects remove " + textOf(project.id);
}

export function removeConfirmMessage(project: ProjectEntry): string {
  const name = textOf(project.description, textOf(project.id));
  return (
    "Remove " +
    name +
    " from the project registry?\nThe directory is not touched."
  );
}

export function pruneCommand(): string {
  return "/projects prune";
}

export function pruneConfirmMessage(deadCount: number): string {
  return (
    "Remove " +
    deadCount +
    " workspace(s) from the project registry?\nTheir directories are not touched."
  );
}

export interface NewWorkspaceInput {
  path: string;
  description?: string;
  scope?: string;
}

/**
 * The create command (#868): `--trust` makes the bridge run
 * `trust.add` before `projectsNew` in one ordered command. Returns
 * `null` for an empty path so the caller can show the inline error.
 */
export function newWorkspaceCommand(input: NewWorkspaceInput): string | null {
  const target = input.path.trim();
  if (!target) return null;
  const desc = (input.description ?? "").trim();
  const chosen = input.scope === "full" ? "full" : "read-only";
  return (
    "/projects new " +
    quoteArg(target) +
    (desc ? " " + quoteArg(desc) : "") +
    " --trust --scope " +
    chosen
  );
}

/** Narrow a `projectsList` reply (`{projects: [...]}`) to rows. */
export function projectsOf(data: unknown): ProjectEntry[] {
  const record = asRecord(data);
  const rows = record ? asArray(record.projects) : asArray(data);
  return rows.filter((row): row is ProjectEntry => asRecord(row) !== null);
}

export const NEW_WORKSPACE_PATH_ERROR = "Enter a directory path.";
export const NOT_CONNECTED_ERROR =
  "Not connected \u2014 try again in a moment.";
