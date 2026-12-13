/**
 * Slash-command menu for the composer (#1083).
 *
 * The command list lives in slashCommands.js (a static client-side
 * projection of CANONICAL_COMMAND_REGISTRY, pinned by
 * slashMenuParity.test.ts) so this file stays under the 300-line cap;
 * index.html loads it first and create() reads it off window.
 *
 * Why hand-rolled, after the ready-made survey (2026-12-12, re-verified
 * against the published bundles): @samline/autocomplete 3.1.0 throws
 * "Autocomplete requires an HTMLInputElement" for a textarea (its target
 * type is `string | HTMLInputElement`, its mount selector is
 * `input[data-autocomplete]`, and the word "textarea" never appears in the
 * bundle). accessible-autocomplete 3.0.2 mounts onto a textarea element
 * but renders its wrapper as a child of the textarea — invalid HTML whose
 * text content becomes the field's initial value — and it owns the field
 * rather than querying a leading "/" token. @algolia/autocomplete-js
 * pulls a Preact runtime and downshift is React-only; tributejs (2022)
 * is unmaintained. The composer is a <textarea>, so no maintained vanilla
 * candidate takes it as its anchor. What remains is the smallest seam
 * behind this module boundary: this file owns the menu, app.js owns the
 * composer. The issue's fallback clause sanctions exactly this shape when
 * the failing property is named, which it is here and in the PR.
 *
 * Scope is deliberately narrow: the menu opens only while the whole
 * composer value is a single whitespace-free token starting with "/"
 * (the issue's "/ on an empty composer"). Accepting replaces the value
 * with "/cmd " and never sends; the server-side privileged check is
 * untouched. Escape closes only the menu (capture phase, stopPropagation)
 * so the a11y stack's topmost-only dismiss never also closes a panel.
 *
 * The menu belongs to the composer's focus: it closes on `focusout`, because
 * its keydown handler lives on the textarea and can never see an Escape
 * pressed elsewhere.
 */
(function () {
  "use strict";

  function create(deps) {
    const COMMANDS =
      (window.KervanSlashCommands && window.KervanSlashCommands.COMMANDS) || [];
    // app.js passes { inputEl, menuEl }; accept both namings so the seam has
    // one vocabulary with every other module (uploadBtn/inputEl/…).
    const input = deps && (deps.input || deps.inputEl);
    const menu = deps && (deps.menu || deps.menuEl);
    if (!input || !menu || typeof document === "undefined")
      return {
        close() {},
        isOpen: () => false,
        acceptByName: () => false,
        onInput() {},
      };
    const doc = input.ownerDocument || document;
    const view = doc.defaultView || window;
    let activeIndex = -1;
    let open = false;
    let dismissedFor = null;

    function filtered() {
      const value = input.value || "";
      if (!value.startsWith("/") || /\s/.test(value)) return [];
      if (dismissedFor === value) return [];
      const q = value.toLowerCase();
      return COMMANDS.filter((c) => c.name.toLowerCase().startsWith(q));
    }

    function render() {
      const items = filtered();
      menu.innerHTML = "";
      items.forEach((c, i) => {
        const row = doc.createElement("div");
        row.id = optId(c);
        row.className = "slash-option" + (i === activeIndex ? " active" : "");
        row.setAttribute("role", "option");
        row.setAttribute("aria-selected", i === activeIndex ? "true" : "false");
        row.dataset.name = c.name;
        const name = doc.createElement("span");
        name.className = "slash-option-name";
        name.textContent = c.name;
        const desc = doc.createElement("span");
        desc.className = "slash-option-desc";
        desc.textContent = c.usage ? c.usage : c.description;
        row.appendChild(name);
        row.appendChild(desc);
        if (c.privileged) {
          const lock = doc.createElement("span");
          // The glyph is aria-hidden; a visually hidden twin carries the
          // meaning, so a screen reader hears "privileged" and not a lock
          // emoji (or nothing).
          lock.className = "slash-option-lock";
          lock.setAttribute("aria-hidden", "true");
          lock.textContent = "\u{1F512}";
          row.appendChild(lock);
          const said = doc.createElement("span");
          said.className = "slash-option-privileged";
          said.textContent = "(privileged)";
          row.appendChild(said);
        }
        menu.appendChild(row);
      });
      open = items.length > 0;
      menu.classList.toggle("hidden", !open);
      if (open) {
        input.setAttribute("aria-expanded", "true");
        if (activeIndex >= 0 && items[activeIndex]) {
          input.setAttribute(
            "aria-activedescendant",
            optId(items[activeIndex]),
          );
        } else {
          input.removeAttribute("aria-activedescendant");
        }
      } else {
        input.setAttribute("aria-expanded", "false");
        input.removeAttribute("aria-activedescendant");
      }
      return items;
    }

    function optId(c) {
      return "slash-opt-" + c.name.slice(1);
    }

    function accept(item) {
      if (!item) return false;
      input.value = item.name + " ";
      dismissedFor = null;
      try {
        input.setSelectionRange(input.value.length, input.value.length);
      } catch {}
      close();
      try {
        input.dispatchEvent(new view.Event("input", { bubbles: true }));
      } catch {}
      input.focus();
      return true;
    }

    function close() {
      open = false;
      activeIndex = -1;
      menu.classList.add("hidden");
      input.setAttribute("aria-expanded", "false");
      input.removeAttribute("aria-activedescendant");
    }

    function onInput() {
      dismissedFor = null;
      activeIndex = filtered().length ? 0 : -1;
      render();
    }

    function onKeydown(e) {
      // IME: never steal a confirming Enter from the composition.
      if (e.isComposing || e.keyCode === 229) return;
      if (!open) return;
      const items = filtered();
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        e.stopPropagation();
        const d = e.key === "ArrowDown" ? 1 : -1;
        activeIndex = items.length
          ? (activeIndex + d + items.length) % items.length
          : -1;
        render();
      } else if (e.key === "Enter" || e.key === "Tab") {
        const item = items[activeIndex >= 0 ? activeIndex : 0];
        if (item) {
          e.preventDefault();
          e.stopPropagation();
          accept(item);
        }
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        dismissedFor = input.value || "";
        close();
      }
    }

    function onPointerDown(e) {
      const row =
        e.target && e.target.closest ? e.target.closest(".slash-option") : null;
      if (!row || !row.dataset.name) return;
      // pointerdown, not click: the composer must keep focus and the row must
      // win over the blur that would close the menu first.
      e.preventDefault();
      const c = COMMANDS.find((x) => x.name === row.dataset.name);
      if (c) accept(c);
    }

    // Leaving the composer retires the menu. Without this it would linger
    // over whatever took the focus, and the a11y layer — which yields Escape
    // to an open menu — would then yield to a handler that cannot fire, so
    // nothing would close at all.
    input.addEventListener("focusout", close);
    input.addEventListener("input", onInput);
    input.addEventListener("keydown", onKeydown, true);
    menu.addEventListener("pointerdown", onPointerDown);

    return {
      close,
      isOpen: () => open,
      // app.js builds the instance eagerly at boot via loadModule, and
      // create() attaches the "input" listener above, so it covers the
      // first keystroke itself; onInput stays reachable from outside for
      // a direct render, not only via the listener.
      onInput,
      acceptByName(name) {
        const c = COMMANDS.find((x) => x.name === name);
        return c ? accept(c) : false;
      },
    };
  }

  window.KervanSlashMenu = { create };
})();
