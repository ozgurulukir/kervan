/**
 * Trust presentation for the projects sidebar (#1239, successor of
 * `projectsTrust.js` #868/#887/#891).
 *
 * `off` is a daemon-wide state (every row or none), so it renders
 * once as a panel-level line; the per-row chip stays for `full`,
 * `read-only` and `none`. The chip is a model, not markup: the Solid
 * component renders text nodes, so no escaping helper is needed.
 */

export type TrustScope = "full" | "read-only" | "off" | "none" | string;

export interface ProjectTrustSource {
  trust_scope?: unknown;
}

export interface TrustBadgeModel {
  label: string;
  /** Extra class suffix; `is-untrusted` only for the `none` scope. */
  className: string;
  title: string;
}

export const GATE_OFF_LINE =
  "Trust gate off \u2014 every workspace runs without a trust check.";

/** Per-row chip label; `off` never reaches here (badge returns null). */
export function trustLabel(project: ProjectTrustSource): string {
  if (project.trust_scope === "full") return "Full";
  if (project.trust_scope === "read-only") return "read-only";
  return "no trust";
}

/** The per-row chip model; `null` for `off`, which the panel line replaces. */
export function trustBadge(
  project: ProjectTrustSource,
): TrustBadgeModel | null {
  if (project.trust_scope === "off") return null;
  const label = trustLabel(project);
  return {
    label,
    className:
      "proj-trust" + (project.trust_scope === "none" ? " is-untrusted" : ""),
    title: "Workspace trust scope: " + label,
  };
}

/** One sentence for the whole panel when the gate enforces nothing. */
export function gateOffLine(
  projects: readonly ProjectTrustSource[] | null | undefined,
): string | null {
  return (projects ?? []).some((p) => p.trust_scope === "off")
    ? GATE_OFF_LINE
    : null;
}
