// Keyboard and screen-reader support for the gateway client.
//
// Three gaps this closes, all of them invisible to a mouse user:
//
//  1. **Nothing could be dismissed from the keyboard.** Every overlay (panel,
//     search, diff, graph, mailbox) was mouse-only: close buttons existed but no
//     Escape path did, so a keyboard user who opened one was stuck in it.
//  2. **The transcript was silent.** `#messages` had no `role="log"`, so a
//     screen reader never announced a reply. Adding a live region naively is
//     worse than not having one — it would read every streamed token — so the
//     region is `aria-busy` while a turn streams and is announced once when the
//     turn settles.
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

  /**
   * Surfaces Escape may dismiss, outermost first: the full-screen modal wins
   * over the panels it covers. `modal: true` means Tab is trapped inside while
   * it is open.
   */
  const DISMISSABLE = [
    { surface: "panel-overlay", close: "panel-close", modal: true },
    { surface: "search-overlay", close: "search-close", modal: false },
    { surface: "diff-panel", close: "btn-close-diff", modal: false },
    { surface: "graph-panel", close: "btn-close-graph", modal: false },
    { surface: "mailbox-panel", close: "btn-mailbox-close", modal: false },
  ];

  const $ = (id) => document.getElementById(id);
  const isOpen = (el) => Boolean(el) && !el.classList.contains("hidden");

  function openSurface() {
    for (const entry of DISMISSABLE) {
      if (isOpen($(entry.surface))) return entry;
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
    $("messages")?.focus();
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
   * Stops are filtered by the app's own hiding convention instead of by layout.
   * `offsetParent` is null for every descendant of a `position: fixed` ancestor,
   * which is exactly what `#panel-overlay` is, and `getClientRects()` is empty
   * until layout has run — both would report "nothing focusable" and silently
   * disable the trap. `.hidden` is the only way this app hides anything.
   */
  function trapTab(event) {
    if (event.key !== "Tab") return;
    const modal = openModal();
    if (!modal) return;
    const stops = [...modal.querySelectorAll(FOCUSABLE)].filter(
      (el) => !el.closest(".hidden"),
    );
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
    if (event.key === "Escape" || event.key === "Esc") {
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
    const transcript = $("messages");
    if (!transcript) return;
    if (busy) transcript.setAttribute("aria-busy", "true");
    else transcript.removeAttribute("aria-busy");
  }

  function install() {
    // Capture phase so a surface that stops propagation cannot swallow Escape.
    document.addEventListener("keydown", onKeydown, true);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", install);
  } else {
    install();
  }

  window.KervanA11y = { setBusy, dismissTopmost };
})();
