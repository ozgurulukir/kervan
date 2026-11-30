/**
 * Registered-projects sidebar — extracted from app.js (#788).
 *
 * See graphVisualizer.js for the classic-script module contract: an IIFE that
 * publishes `create(deps)`, wired through `moduleGuard.js` so a half-deploy
 * leaves the rest of the page alive instead of throwing at boot.
 *
 * The rule that earns the extraction: **a row is a promise that a tab can be
 * opened.** A registered project outlives the directory it names — a `/tmp`
 * checkout after a reboot, a renamed repo, a deleted experiment — and the gateway
 * refuses such a workspace *after* the handshake, so the old row created a tab
 * that could only park. `projectsList` now reports `exists` per entry (#788), and
 * a row whose directory is gone is rendered unavailable: labelled in text, given
 * `aria-disabled` and the path as its tooltip, and given no click handler at all,
 * rather than a button that produces a refusal. It is deliberately *not* faded —
 * no fade clears AA in every theme, and the measured reasons are in `style.css`.
 *
 * Scope, stated so nobody has to guess: this closes the *sidebar* path. Tabs
 * restored from `localStorage` (#723) are connected before any `projectsList`
 * reply exists, so those still reach the gateway and are parked there.
 *
 * `exists === undefined` keeps the row openable — see the field's contract in
 * `ts-ipc/protocol/projects.ts` rather than a copy of it here.
 */
(function () {
  "use strict";

  function create(deps) {
    const { listEl, esc, getActiveTab, getTab, openHome, openProject } = deps;

    /** Is the pinned Home HQ entry the tab on screen? */
    function homeIsActive() {
      const activeTab = getActiveTab();
      return (
        activeTab === "__home__" ||
        activeTab === "__default__" ||
        getTab(activeTab)?.state?.sessionId === "home"
      );
    }

    /** `…/last/27/chars` — a path that fits a sidebar row without hiding the tail. */
    function shorten(cwd) {
      return cwd.length > 28 ? "\u2026" + cwd.slice(-27) : cwd;
    }

    function homeRow() {
      const div = document.createElement("div");
      div.className = "project-item" + (homeIsActive() ? " active" : "");
      div.dataset.cwd = "__home__";
      div.innerHTML =
        '<div class="proj-name">🏠 Home HQ</div><div class="proj-path">Central Orchestrator</div>';
      div.onclick = () => openHome();
      return div;
    }

    /**
     * One registered project the daemon could not open gets a label and no handler:
     * `aria-disabled` on a `div` is a statement about the row, not a dead control,
     * and nothing here pretends to respond.
     */
    function projectRow(p, activeTab) {
      // `cwd` is the only row field a malformed reply could omit, and it is used
      // three times below: a throw here would take the whole sidebar with it.
      const cwd = p.cwd || "";
      const missing = p.exists === false;
      const div = document.createElement("div");
      div.className =
        "project-item" +
        (cwd === activeTab ? " active" : "") +
        (missing ? " is-unopenable" : "");
      div.dataset.cwd = cwd;
      div.innerHTML =
        // The badge is a *sibling* of .proj-name, never a child of it. The row is
        // not dimmed today — no fade survives AA in every theme (see style.css) —
        // but a dim is `opacity`, which composites the whole subtree, and the one
        // string that explains the row must not be inside whatever gets faded next.
        '<div class="proj-name">' +
        esc(p.description || p.id) +
        "</div>" +
        (missing ? '<span class="proj-unopenable">not openable</span>' : "") +
        '<div class="proj-path">' +
        esc(shorten(cwd)) +
        "</div>";
      if (missing) {
        // The daemon answered `false`, which covers "gone", "not a directory" and
        // "could not be reached" without distinguishing them: say the one thing all
        // three share. Nothing here can prune the entry (#788 part B is still open).
        div.setAttribute("aria-disabled", "true");
        div.title = "Not openable from the daemon: " + cwd;
        return div;
      }
      div.onclick = () => openProject(p);
      return div;
    }

    /** Replace the whole list. `projects` is `projectsList`'s `projects` array. */
    function render(projects) {
      listEl.innerHTML = "";
      listEl.appendChild(homeRow());
      const activeTab = getActiveTab();
      for (const p of projects) {
        // `home` is the pinned row above; rendering it twice would make the
        // sidebar claim two entries for one workspace.
        if (p.id === "home") continue;
        listEl.appendChild(projectRow(p, activeTab));
      }
    }

    return { render };
  }

  window.KervanProjectsPanel = { create };
})();
