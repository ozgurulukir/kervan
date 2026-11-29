/**
 * Project-registry payloads (#788).
 *
 * Split out of `payloads.ts`, which is past the file-length cap; the Projects
 * verbs are a self-contained group, so they move together. `payloads.ts`
 * re-exports them, and every existing `from "./payloads.js"` import keeps
 * working.
 */

export interface ProjectsSwitchParams {
  id_prefix: string;
}

export interface ProjectsNewParams {
  cwd: string;
  description?: string;
}

export interface ProjectsUpdateDescParams {
  id_prefix: string;
  description: string;
}

export interface ProjectsStatusParams {
  id_prefix: string;
}

/** One row of `projectsList` (#788). */
export interface ProjectSummary {
  id: string;
  /** Registry entries carry no display name today; consumers fall back to `id`. */
  name?: string;
  cwd: string;
  description?: string;
  created_at?: string;
  last_accessed?: string | null;
  /** Hash of `cwd`, used as the session key by the client tab model. */
  session_id?: string;
  active_teams?: Array<{
    id: string;
    task?: string;
    mode?: string;
    agent_count?: number;
  }>;
  /**
   * Whether `cwd` still exists as a directory **on the daemon host** (#788).
   *
   * A registry entry outlives the directory it names, so every surface that
   * offers the entry as something to open must say so before the click: the web
   * sidebar greys the row and stops creating a tab that the gateway could only
   * refuse, and `/project list` prints a `⚠ missing` marker.
   *
   * `undefined` means the daemon predates the field — treat the project as
   * openable, which is the pre-#788 behaviour and what a version-skewed client
   * has to do.
   */
  exists?: boolean;
}

export interface ProjectsListResult {
  projects: ProjectSummary[];
  count: number;
}
