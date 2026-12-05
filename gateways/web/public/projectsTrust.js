/**
 * Trust presentation for the projects sidebar (#868, #887, #891).
 *
 * Extracted from projectsPanel.js, which sits at the 300-line cap. `off` is a
 * daemon-wide state (every row or none), so it renders once at panel level; the
 * per-row chip stays for `full`, `read-only` and `none`. A classic script, like
 * projectsPanel.js (window global, no module loader).
 */
(function () {
  "use strict";
  function label(p) {
    if (p.trust_scope === "full") return "Full";
    if (p.trust_scope === "read-only") return "read-only";
    // `off` never reaches here: badge() returns before calling label().
    return "no trust";
  }
  /** The per-row chip; empty for `off`, which the panel line replaces. */
  function badge(p, esc) {
    if (p.trust_scope === "off") return "";
    const trust = label(p);
    return (
      '<span class="proj-trust' +
      (p.trust_scope === "none" ? " is-untrusted" : "") +
      '" title="Workspace trust scope: ' +
      esc(trust) +
      '">' +
      esc(trust) +
      "</span>"
    );
  }
  /** One sentence for the whole panel when the gate enforces nothing (#891). */
  function gateOffLine(projects) {
    return (projects || []).some(function (p) {
      return p.trust_scope === "off";
    })
      ? "Trust gate off \u2014 every workspace runs without a trust check."
      : null;
  }
  window.KervanProjectsTrust = { badge: badge, gateOffLine: gateOffLine };
})();
