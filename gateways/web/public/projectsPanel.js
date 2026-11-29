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
 * a row whose directory is gone is rendered unavailable: dimmed, labelled, and
 * with no click handler at all, rather than a button that produces a refusal.
 *
 * `exists === undefined` means the daemon predates the field (a stale browser
 * cache against a new app.js, or the reverse): the row stays openable, which is
 * the pre-#788 behaviour and the only honest reading of "not told".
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
     * One registered project. A missing directory gets a label and no handler:
     * `aria-disabled` on a `div` is a statement about the row, not a dead control,
     * and nothing here pretends to respond.
     */
    function projectRow(p, activeTab) {
      const missing = p.exists === false;
      const div = document.createElement("div");
      div.className =
        "project-item" +
        (p.cwd === activeTab ? " active" : "") +
        (missing ? " is-missing" : "");
      div.dataset.cwd = p.cwd;
      div.innerHTML =
        '<div class="proj-name">' +
        esc(p.description || p.id) +
        (missing ? ' <span class="proj-missing">missing</span>' : "") +
        '</div><div class="proj-path">' +
        esc(shorten(p.cwd)) +
        "</div>";
      if (missing) {
        // Say only what is true: nothing here can prune the entry, so the row
        // states the fact and the tab is simply not offered (#788).
        div.setAttribute("aria-disabled", "true");
        div.title = "Directory not found on the host: " + p.cwd;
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
