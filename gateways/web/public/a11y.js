// Keyboard and screen-reader support for the gateway client.
//
// Three gaps this closes, all of them invisible to a mouse user:
//
//  1. **Nothing could be dismissed from the keyboard.** Every overlay (panel,
//     search, diff, graph, mailbox) was mouse-only: close buttons existed but no
//     Escape path did, so a keyboard user who opened one was stuck in it.
//  2. **The transcript was silent.** The container a reply is written into had
//     no `role="log"`, so a screen reader never announced anything. That
//     container is created per tab (`createTab`), not the static `#messages`
//     element — which is `display: none` and never written to — so the region is
//     stamped on by `decorateTranscript` from the one place tabs are born.
//     Adding a live region naively is worse than not having one: it would read
//     every streamed token, so the active region is `aria-busy` while a turn
//     streams and is announced once when the turn settles.
//  3. **Focus was lost.** Closing a surface left focus on an element inside it,
//     which strands keyboard users at the top of the document.
//
// Escape deliberately *clicks the surface's own close control* instead of
// re-implementing the close: those handlers carry teardown the class list does
// not (`btn-close-graph` also leaves full-width mode), and a second close path
// would drift from them. Each entry therefore names the control it clicks, and
// the test asserts every named control exists in `index.html`.
(function () {
  "use strict";

  const FOCUSABLE =
    'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

  /** One transcript container per tab (`createTab`); inactive ones are hidden. */
  const TRANSCRIPT_CLASS = "tab-messages";

  /**
   * Surfaces Escape may dismiss, in paint order — z-index 100 dialog, then the
   * z-60 sidebar, the z-20 inspector drawer, and the z-10 search overlay and
   * panels — not in order of importance: dismissing the sidebar first would close
   * the surface hidden behind the open dialog, and `openModal` would read its
   * `modal: false` and stop trapping Tab inside `role="dialog" aria-modal="true"`.
   * `modal: true` means Tab is trapped while the surface is open. `openClass`
   * names the class that means "open" for a surface that is not toggled with
   * `.hidden`; the narrow-screen drawer is one.
   */
  const DISMISSABLE = [
    { surface: "panel-overlay", close: "panel-close", modal: true },
    // z-index 60: above the panels and the search overlay, below the dialog.
    {
      surface: "sidebar",
      close: "btn-sidebar",
      modal: false,
      openClass: "drawer-open",
    },
    // z-index 20: the graph node inspector, above the panels it covers.
    {
      surface: "graph-inspector-drawer",
      close: "btn-close-inspector",
      modal: false,
    },
    { surface: "search-overlay", close: "search-close", modal: false },
    { surface: "diff-panel", close: "btn-close-diff", modal: false },
    { surface: "graph-panel", close: "btn-close-graph", modal: false },
    { surface: "mailbox-panel", close: "btn-mailbox-close", modal: false },
  ];

  const $ = (id) => document.getElementById(id);
  const isOpen = (el, entry) =>
    Boolean(el) &&
    (entry.openClass
      ? el.classList.contains(entry.openClass)
      : !el.classList.contains("hidden"));

  /**
   * Visible without asking for layout. The app hides things two ways — the
   * `.hidden` class and inline `style.display` (the model-picker row inside the
   * panel, the transcript of an inactive tab) — and `offsetParent` /
   * `getClientRects()` cannot be used at all here: the former is null for every
   * descendant of a `position: fixed` ancestor, which is what `#panel-overlay`
   * is, and the latter is empty until layout has run. Either would report
   * "nothing focusable" and disable the Tab trap without a sound.
   */
  function isVisible(el) {
    for (
      let node = el;
      node && node.nodeType === 1;
      node = node.parentElement
    ) {
      if (node.classList.contains("hidden") || node.hasAttribute("inert"))
        return false;
      if (node.hasAttribute("hidden") || node.style.display === "none")
        return false;
    }
    return true;
  }

  /** The transcript of the tab the operator is looking at, if any. */
  function activeTranscript() {
    return (
      [...document.querySelectorAll(`.${TRANSCRIPT_CLASS}`)].find(isVisible) ??
      null
    );
  }

  /**
   * Stamp live-region semantics onto a freshly created transcript. Called from
   * `createTab`, the only place one is born, so no future container can be added
   * without them.
   */
  function decorateTranscript(el) {
    if (!el) return;
    el.setAttribute("role", "log");
    el.setAttribute("aria-live", "polite");
    // `role="log"` already implies additions; widening to `text` would announce
    // every in-place rewrite of a streaming node.
    el.setAttribute("aria-relevant", "additions");
    el.setAttribute("aria-label", "Conversation");
    // A scroll container has to be reachable by keyboard to be scrollable at all.
    el.setAttribute("tabindex", "0");
  }

  function openSurface() {
    for (const entry of DISMISSABLE) {
      if (isOpen($(entry.surface), entry)) return entry;
    }
    return null;
  }

  function openModal() {
    const entry = openSurface();
    return entry && entry.modal ? $(entry.surface) : null;
  }

  /** Send focus somewhere a keyboard user can continue from. */
  function returnFocus() {
    const input = $("input");
    if (input && !input.disabled) {
      input.focus();
      return;
    }
    // No composer (read-only surface): the transcript is focusable for scrolling.
    activeTranscript()?.focus();
  }

  function dismissTopmost() {
    const entry = openSurface();
    if (!entry) return false;
    const close = $(entry.close);
    // No control means the surface is not the app's to dismiss; do nothing
    // rather than hide something the rest of the app still thinks is open.
    if (!close) return false;
    const surface = $(entry.surface);
    close.click();
    // If the surface's handler already moved focus, leave it alone.
    if (
      surface.contains(document.activeElement) ||
      document.activeElement === document.body
    ) {
      returnFocus();
    }
    return true;
  }

  /**
   * Keep Tab inside an open modal. Without this, Tab walks into the page behind
   * the dialog: visually covered, still focusable, and invisible to the user.
   *
   * Stops come from `isVisible`, which is layout-free — see its comment for why
   * a layout-derived predicate would silently disable this trap.
   */
  function trapTab(event) {
    if (event.key !== "Tab") return;
    const modal = openModal();
    if (!modal) return;
    const stops = [...modal.querySelectorAll(FOCUSABLE)].filter(isVisible);
    if (!stops.length) return;
    const first = stops[0];
    const last = stops[stops.length - 1];
    if (!modal.contains(document.activeElement)) {
      event.preventDefault();
      first.focus();
      return;
    }
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  function onKeydown(event) {
    // Escape also cancels an IME candidate window; that is not a dismissal.
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape" || event.key === "Esc") {
      // The slash-command menu (#1083) is a composer-local surface with the
      // highest paint order inside the input area, and slashMenu.js owns its
      // dismissal from a capture-phase listener on the textarea itself. This
      // document-capture listener runs FIRST, so without a yield the first
      // Escape would close whatever panel sits behind the composer and
      // leave the menu open over it. Yield exactly one press to an open
      // menu; the next press reaches the dismiss stack below.
      // Only while the composer holds the focus: the menu closes on the
      // composer's `focusout`, but a press that lands between the two must
      // still reach the dismiss stack rather than be dropped.
      const slashMenu = document.getElementById("slash-menu");
      if (
        slashMenu &&
        !slashMenu.classList.contains("hidden") &&
        slashMenu.children.length > 0 &&
        document.activeElement === document.getElementById("input")
      ) {
        return;
      }
      // A dialog is the topmost thing; dismiss one surface, never two at once.
      if (dismissTopmost()) {
        event.preventDefault();
        event.stopPropagation();
      }
      return;
    }
    trapTab(event);
  }

  /**
   * Mark the transcript busy while a turn streams. A `role="log"` region is
   * announced politely; announcing each token would make the page unusable with
   * a screen reader, so the region is muted until the turn settles and the
   * accumulated reply is announced once.
   */
  function setBusy(busy) {
    const transcript = activeTranscript();
    if (!transcript) return;
    if (busy) transcript.setAttribute("aria-busy", "true");
    else transcript.removeAttribute("aria-busy");
  }

  // Installed immediately rather than on DOMContentLoaded: the listener only
  // needs `document`, which exists the moment this script runs, and every DOM
  // lookup happens per event. Deferring would leave a window in which a
  // keypress — and `decorateTranscript`, which app.js calls from `createTab`
  // before that event — has nowhere to land.
  // Capture phase so a surface that stops propagation cannot swallow Escape.
  document.addEventListener("keydown", onKeydown, true);

  window.KervanA11y = { setBusy, decorateTranscript };
})();
