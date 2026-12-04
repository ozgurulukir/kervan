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
    const {
      listEl,
      newWorkspaceEl,
      esc,
      getActiveTab,
      getTab,
      openHome,
      openProject,
      submitPrompt,
      confirmAction,
    } = deps;
    const ask =
      confirmAction ||
      ((message) =>
        typeof window !== "undefined" && typeof window.confirm === "function"
          ? window.confirm(message)
          : true);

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

    /** Remove a registry entry by id, never by index (a re-render cannot retarget it). */
    function removeButton(p) {
      const blocked = (p.active_teams || []).length > 0;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "project-remove";
      btn.textContent = "×";
      btn.disabled = blocked;
      btn.title = blocked
        ? "Cannot remove: an active team run uses this workspace"
        : "Remove from registry (the directory is not touched)";
      btn.setAttribute(
        "aria-label",
        "Remove " + (p.description || p.id) + " from the registry",
      );
      btn.onclick = (event) => {
        if (event && typeof event.stopPropagation === "function")
          event.stopPropagation();
        if (blocked || !submitPrompt) return;
        if (
          !ask(
            `Remove ${p.description || p.id} from the project registry?\nThe directory is not touched.`,
          )
        )
          return;
        submitPrompt("/projects remove " + p.id);
      };
      return btn;
    }

    /** Human label for the trust step that gates create/switch (#868). */
    function trustLabel(p) {
      if (p.trust_scope === "full") return "Full";
      if (p.trust_scope === "read-only") return "read-only";
      return "no trust";
    }

    function trustBadge(p) {
      const trust = trustLabel(p);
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

    /**
     * The create affordance (#868). It submits the slash bridge rather than a new
     * RPC allowlist entry, because `projectsNew` is a durable mutator deliberately
     * kept out of `rpcAllowlist.ts`. `--trust` makes the bridge run `trust.add`
     * before `projectsNew` in one ordered command.
     */
    function mountNewWorkspace() {
      if (!newWorkspaceEl || !submitPrompt) return;
      const path = document.createElement("input");
      path.type = "text";
      path.className = "project-new-path";
      path.placeholder = "/path/to/workspace";
      path.setAttribute("aria-label", "New workspace path");
      const description = document.createElement("input");
      description.type = "text";
      description.className = "project-new-desc";
      description.placeholder = "Description (optional)";
      description.setAttribute("aria-label", "New workspace description");
      const scope = document.createElement("select");
      scope.className = "project-new-scope";
      scope.setAttribute("aria-label", "Workspace trust scope");
      for (const [value, label] of [
        ["read-only", "Trust: read-only (default)"],
        ["full", "Trust: full"],
      ]) {
        const option = document.createElement("option");
        option.value = value;
        option.textContent = label;
        scope.appendChild(option);
      }
      const button = document.createElement("button");
      button.type = "button";
      button.className = "project-new-add";
      button.textContent = "Add workspace";
      const error = document.createElement("div");
      error.className = "project-new-error";
      error.setAttribute("role", "status");
      button.onclick = () => {
        const target = String(path.value || "").trim();
        if (!target) {
          error.textContent = "Enter a directory path.";
          return;
        }
        const desc = String(description.value || "").trim();
        const chosen = scope.value === "full" ? "full" : "read-only";
        const command =
          "/projects new " +
          target +
          (desc ? " " + desc : "") +
          " --trust --scope " +
          chosen;
        if (!submitPrompt(command)) {
          error.textContent = "Not connected \u2014 try again in a moment.";
          return;
        }
        path.value = "";
        description.value = "";
        error.textContent = "";
      };
      for (const node of [path, description, scope, button, error]) {
        newWorkspaceEl.appendChild(node);
      }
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
        "</div>" +
        trustBadge(p);
      div.appendChild(removeButton(p));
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
      const live = [];
      const dead = [];
      for (const p of projects) {
        // `home` is the pinned row above; rendering it twice would make the
        // sidebar claim two entries for one workspace.
        if (p.id === "home") continue;
        (p.exists === false ? dead : live).push(p);
      }
      for (const p of live) listEl.appendChild(projectRow(p, activeTab));
      if (dead.length === 0) return;

      // Dead rows collapse behind one summary row (#869). This is derived from
      // `exists === false`, not a stored `hidden` flag: nothing migrates.
      let collapsed = true;
      const deadRows = dead.map((p) => {
        const row = projectRow(p, activeTab);
        setCollapsed(row, true);
        return row;
      });
      const summary = document.createElement("div");
      summary.className = "project-dead-summary";
      summary.setAttribute("role", "button");
      summary.setAttribute("tabindex", "0");
      summary.innerHTML =
        '<span class="project-dead-count">\u26a0 ' +
        dead.length +
        " not openable</span>";
      const toggle = () => {
        collapsed = !collapsed;
        for (const row of deadRows) setCollapsed(row, collapsed);
      };
      summary.onclick = toggle;
      summary.onkeydown = (event) => {
        if (event.key === "Enter" || event.key === " ") {
          if (typeof event.preventDefault === "function")
            event.preventDefault();
          toggle();
        }
      };
      const prune = document.createElement("button");
      prune.type = "button";
      prune.className = "project-prune";
      prune.textContent = "Remove " + dead.length;
      prune.title = "Unregister every workspace this daemon cannot open";
      prune.onclick = (event) => {
        if (event && typeof event.stopPropagation === "function")
          event.stopPropagation();
        if (!submitPrompt) return;
        if (
          !ask(
            `Remove ${dead.length} workspace(s) from the project registry?\nTheir directories are not touched.`,
          )
        )
          return;
        submitPrompt("/projects prune");
      };
      summary.appendChild(prune);
      listEl.appendChild(summary);
      for (const row of deadRows) listEl.appendChild(row);
    }

    function setCollapsed(row, value) {
      const base = String(row.className || "")
        .replace(/\bis-collapsed\b/g, "")
        .trim();
      row.className = value
        ? base
          ? base + " is-collapsed"
          : "is-collapsed"
        : base;
    }

    mountNewWorkspace();
    return { render };
  }

  window.KervanProjectsPanel = { create };
})();
