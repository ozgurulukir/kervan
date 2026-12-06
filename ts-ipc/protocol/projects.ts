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

export interface ProjectsRemoveParams {
  /** Project id or unique id prefix; an exact id wins over a prefix match. */
  id_prefix: string;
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
   * Whether the daemon can open `cwd` as a workspace (#788).
   *
   * A registry entry outlives the directory it names, so a surface that offers the
   * entry as *something to open* should say so **before** the click rather than
   * after the refusal: the web sidebar labels such a row `not openable` and stops
   * creating a tab that the gateway could only refuse, and `/project list` marks it
   * in the row. Nothing is greyed out: a fade dark enough to read as a cue is below
   * AA in the light themes, so the label carries the state instead.
   *
   * `false` means "the daemon asked and could not confirm an openable directory",
   * not "the directory is gone": a missing path, a regular file, a permission or
   * I/O error all end here, because the daemon cannot tell them apart from its side.
   * Surfaces should word it that way.
   *
   * `undefined` means the daemon could not answer — it predates the field, the
   * batch that stats the registry was busy, the entry was never reached, or the
   * `stat` did not come back in time. Treat the project as openable, which is the
   * pre-#788 behaviour and the only honest reading of "not told"; never invent a
   * negative.
   */
  exists?: boolean;
  /**
   * The trust scope this workspace will actually run with (#868, #887).
   *
   * `"full"` and `"read-only"` come from the trust registry; `"none"` means no
   * entry while a workspace needs one, or a trusted entry whose recorded `origin`
   * remote no longer matches the workspace's current remote (the admission gate's
   * `RemoteChanged`), downgraded honestly without a per-row git spawn. Either way
   * a create/switch will hit the gate and be refused. The panel shows this before
   * an operator clicks "Add workspace" instead of letting the refusal explain it.
   *
   * `"off"` means the gate enforces nothing at all — `trust_gate.enabled` is
   * `false`, which is the shipped default — so no entry is needed and **this is
   * not a refusal**. Surfaces must not word it as one: #887 was the web sidebar
   * painting a red `no trust` on every row of a default install, for `"none"`
   * that nothing consulted. The daemon reports the *effective* scope rather than
   * the raw registry state precisely so a surface never has to combine this with
   * a second field to decide whether to warn.
   */
  trust_scope?: "full" | "read-only" | "none" | "off";
}

export interface ProjectsListResult {
  projects: ProjectSummary[];
  count: number;
}
