/**
 * Client module guard (#739).
 *
 * `index.html` loads `app.js` behind its sibling bundles, and `app.js` reads
 * seven of them at top level (`create(...)`) plus one static member. A half-deploy — a new
 * `app.js` against a sibling that has not landed yet, which is what a tree served
 * mid-copy or a stale browser cache produces — threw on the first such read, so
 * every top-level statement after it never ran: no listeners, no `connectTab`, a
 * page that shows its shell and never boots.
 *
 * `loadModule` makes that a named, announced loss instead of a fatal one: the page
 * boots, the file that did not arrive is written to the status line and to the
 * transcript once, and every method the module owned stays callable as a no-op, so
 * the features that did load keep working. The fallbacks are the pre-module
 * behaviour where one exists (`capTranscriptFor` → unbounded transcript,
 * `askForTail` → no replay) and silence where none does — a control whose whole job
 * belonged to the missing file has nothing honest to do.
 */
(function () {
  "use strict";

  /**
   * What each module's `create()` returns, and what calling it means when the file
   * is absent. It lives here rather than at the call sites because `app.js` is at its
   * line cap, and `moduleGuard.test.ts` compares it against each module's real API,
   * so a method added to a module cannot silently lose its stub.
   */
  const MODULE_APIS = {
    "tabHistory.js": {
      historyTailAction: () => "drop",
      askForTail: () => false,
      requestTail: () => false,
      forgetTailRequest: () => {},
      retireTailRequest: () => {},
      handleTabTalkTail: () => "drop",
    },
    "turnState.js": {
      capTranscriptFor: () => 0,
      retirePendingTools: () => {},
      resetTurnState: () => {},
      releaseUnstartedTurn: () => {},
      restoreParkedRefusal: () => {},
      // Without the module the merge policy is gone with it: put the refused
      // text back the pre-#741 way rather than dropping the operator's prompt.
      mergeComposer: (draft, refused) => refused || draft || "",
      switchDraft: () => null,
      inheritDraft: () => {},
      clearTranscript: () => 0,
    },
    "toolCards.js": {
      addToolCall: () => {},
      addToolResult: () => {},
      // A dead toolCards module must not reintroduce the escaped-JSON diff
      // (#1160): the card gate extracts text through this, so the stub keeps
      // the plain-string case working and yields "" for objects — no diff
      // summary (the diff panel is a separate module), but no crash.
      toolOutputText: (_name, output) =>
        typeof output === "string" ? output : "",
    },
    // The diff panel split out of toolCards.js (#1160); a dead bundle costs
    // the panel only, never the card or the gate.
    "diffPanel.js": {
      showDiffPreview: () => {},
      // #1164: the card's diff gate lives here now; a dead panel costs the
      // summary-and-button branch, never the card's verbatim dump.
      looksLikeDiff: () => false,
      diffSummary: () => ({
        add: 0,
        del: 0,
        files: 1,
        hunks: 0,
        label: "+0 \u22120 \u00B7 1 file \u00B7 0 hunks",
      }),
    },
    "attachments.js": {
      getPendingImages: () => [],
      getPendingDocuments: () => [],
      buildAttachments: () => [],
      clearPendingImages: () => {},
      clearPendingDocuments: () => {},
      renderImagePreview: () => {},
      renderDocPreview: () => {},
      // A dead attachments module stages nothing; the refusal names the
      // missing file rather than silently eating the drop (#1083).
      addFiles: () => false,
    },
    "panels.js": {
      renderMemoryPanel: () => {},
      renderCronPanel: () => {},
      renderMcpPanel: () => {},
      requestMcpRefresh: () => {},
      renderTasksPanel: () => {},
    },
    // #1083: a dead slash menu must not take typing with it — every method is
    // a no-op and the composer keeps working without the affordance.
    "slashMenu.js": {
      close: () => {},
      isOpen: () => false,
      acceptByName: () => false,
      onInput: () => {},
    },
    // Panel bundles (#770) wire themselves through the injected setter; their
    // factory still returns an object because loadModule needs a truthy API.
    "graphVisualizer.js": {},
    "livePanel.js": {
      render: () => {},
    },
    "mailboxPanel.js": {},
    // Rendering the sidebar needs no failure fallback beyond "no rows": the list
    // is rebuilt from the next `projectsList`, and the file is named when it is
    // missing (#788).
    "projectsPanel.js": {
      render: () => {},
    },
    // A dead trust renderer must degrade loudly, not silently strip the
    // security chips from every row (#891): the stub renders no chip and no
    // panel line, and names the missing file in the banner.
    "projectsTrust.js": {
      badge: () => "",
      gateOffLine: () => null,
    },
  };

  /** Static members `app.js` reads off a module object, and their absent-file values. */
  const MODULE_STATICS = {
    "attachments.js": { formatFileSize: (bytes) => bytes + " B" },
  };

  /**
   * @param {object} deps
   * @param {(text: string, cls?: string) => void} deps.setStatus
   * @param {(html: string) => void} deps.addSystemMessage
   * @param {(s: string) => string} deps.esc
   * @param {() => boolean} deps.isBooted  false until a transcript exists to write to;
   *   a one-shot gate — a page that cannot create one has a louder problem than this
   */
  function create(deps) {
    const { setStatus, addSystemMessage, esc, isBooted } = deps;
    /** Files that did not arrive — reported once the page can be told. */
    const missing = new Set();
    const announced = new Set();

    function announce(file) {
      if (announced.has(file) || !isBooted()) return;
      announced.add(file);
      console.error("[kervan] " + file + " did not load");
      setStatus(file + " did not load — reload the page", "error");
      addSystemMessage(
        "\u26A0 <b>" +
          esc(file) +
          "</b> did not load, so its features are off. This page is stale: " +
          "reload it once the deploy has finished.",
      );
    }

    /** Callable stand-ins, so a surviving feature never hits `undefined is not a function`. */
    function stubFor(file) {
      const api = MODULE_APIS[file] || {};
      const stub = {};
      for (const name of Object.keys(api))
        stub[name] = (...args) => {
          announce(file);
          return api[name](...args);
        };
      return stub;
    }

    /**
     * `window.KervanX.create(deps)`, or a stub that names the missing file.
     * A factory that throws is treated exactly like a file that never loaded: the
     * module is broken either way, and the page must keep booting.
     */
    function loadModule(file, module, moduleDeps) {
      let api = null;
      try {
        api = module?.create?.(moduleDeps) || null;
      } catch (err) {
        console.error("[kervan] " + file + " threw while creating:", err);
      }
      if (api) return api;
      missing.add(file);
      return stubFor(file);
    }

    /** A module's static member (`formatFileSize`), or its absent-file stand-in. */
    function moduleMember(file, module, name) {
      const value = module?.[name];
      if (typeof value === "function") return value;
      missing.add(file);
      const fallback = MODULE_STATICS[file]?.[name] ?? (() => undefined);
      return (...args) => {
        announce(file);
        return fallback(...args);
      };
    }

    /** Name every missing file once. */
    function announceAll() {
      for (const file of missing) announce(file);
    }

    // The only boot-time trigger, and it has to be a timer: `app.js` reads its last
    // factory near the end of the file, so a call from its `init()` would report
    // before `panels.js` was ever asked for. A timer runs after the whole document
    // has finished executing. A stub call announces itself earlier if it comes to
    // that first; `announce()` is idempotent per file.
    setTimeout(announceAll, 0);

    return { loadModule, moduleMember, missingModules: missing };
  }

  window.KervanModuleGuard = { create, MODULE_APIS, MODULE_STATICS };
})();
