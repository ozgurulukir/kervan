/**
 * Keyboard and screen-reader support migrated from `a11y.js` (#717, #1083).
 * Pure DOM helpers plus an installable capture-phase keydown handler.
 */
export const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

export const TRANSCRIPT_CLASS = "tab-messages";

export interface DismissEntry {
  surface: string;
  close: string;
  modal: boolean;
  openClass?: string;
}

export const DISMISSABLE: readonly DismissEntry[] = [
  { surface: "panel-overlay", close: "panel-close", modal: true },
  {
    surface: "sidebar",
    close: "btn-sidebar",
    modal: false,
    openClass: "drawer-open",
  },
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

export const TRANSCRIPT_ATTRIBUTES = {
  role: "log",
  "aria-live": "polite",
  "aria-relevant": "additions",
  "aria-label": "Conversation",
  tabindex: "0",
} as const;

export function decorateTranscript(el: Element | null): void {
  if (!el) return;
  for (const [name, value] of Object.entries(TRANSCRIPT_ATTRIBUTES)) {
    el.setAttribute(name, value);
  }
}

export function isVisible(el: Element | null): boolean {
  for (let node: Element | null = el; node; node = node.parentElement) {
    if (node.classList.contains("hidden") || node.hasAttribute("inert"))
      return false;
    if (node.hasAttribute("hidden")) return false;
    const style = (node as HTMLElement).style;
    if (style && style.display === "none") return false;
  }
  return Boolean(el);
}

function entryIsOpen(el: Element | null, entry: DismissEntry): boolean {
  if (!el) return false;
  return entry.openClass
    ? el.classList.contains(entry.openClass)
    : !el.classList.contains("hidden");
}

function byId(doc: Document, id: string): Element | null {
  return doc.getElementById(id);
}

export function activeTranscript(doc: Document): HTMLElement | null {
  return (
    [...doc.querySelectorAll<HTMLElement>("." + TRANSCRIPT_CLASS)].find((el) =>
      isVisible(el),
    ) ?? null
  );
}

export function openSurface(
  doc: Document,
  entries: readonly DismissEntry[] = DISMISSABLE,
): DismissEntry | null {
  for (const entry of entries) {
    if (entryIsOpen(byId(doc, entry.surface), entry)) return entry;
  }
  return null;
}

export function openModal(
  doc: Document,
  entries: readonly DismissEntry[] = DISMISSABLE,
): Element | null {
  const entry = openSurface(doc, entries);
  return entry?.modal ? byId(doc, entry.surface) : null;
}

export function returnFocus(doc: Document): void {
  const input = byId(doc, "input") as
    | HTMLTextAreaElement
    | HTMLInputElement
    | null;
  if (input && !input.disabled) {
    input.focus();
    return;
  }
  activeTranscript(doc)?.focus();
}

export function dismissTopmost(
  doc: Document,
  entries: readonly DismissEntry[] = DISMISSABLE,
): boolean {
  const entry = openSurface(doc, entries);
  if (!entry) return false;
  const close = byId(doc, entry.close) as HTMLElement | null;
  if (!close) return false;
  const surface = byId(doc, entry.surface);
  close.click();
  if (
    (surface && surface.contains(doc.activeElement)) ||
    doc.activeElement === doc.body
  ) {
    returnFocus(doc);
  }
  return true;
}

export function trapTab(doc: Document, event: KeyboardEvent): void {
  if (event.key !== "Tab") return;
  const modal = openModal(doc);
  if (!modal) return;
  const stops = [...modal.querySelectorAll(FOCUSABLE)].filter(
    isVisible,
  ) as HTMLElement[];
  if (!stops.length) return;
  const first = stops[0] as HTMLElement;
  const last = stops[stops.length - 1] as HTMLElement;
  if (!modal.contains(doc.activeElement)) {
    event.preventDefault();
    first.focus();
    return;
  }
  if (event.shiftKey && doc.activeElement === first) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && doc.activeElement === last) {
    event.preventDefault();
    first.focus();
  }
}

function slashMenuOpenForComposer(doc: Document): boolean {
  const menu = byId(doc, "slash-menu");
  const input = byId(doc, "input");
  if (!menu || !input) return false;
  return (
    !menu.classList.contains("hidden") &&
    menu.children.length > 0 &&
    doc.activeElement === input
  );
}

export function handleA11yKeydown(doc: Document, event: KeyboardEvent): void {
  if (event.isComposing || event.keyCode === 229) return;
  if (event.key === "Escape" || event.key === "Esc") {
    if (slashMenuOpenForComposer(doc)) return;
    if (dismissTopmost(doc)) {
      event.preventDefault();
      event.stopPropagation();
    }
    return;
  }
  trapTab(doc, event);
}

export function installA11y(doc: Document): () => void {
  const listener = (event: KeyboardEvent) => handleA11yKeydown(doc, event);
  doc.addEventListener("keydown", listener, true);
  return () => doc.removeEventListener("keydown", listener, true);
}

export function setBusy(doc: Document, busy: boolean): void {
  const transcript = activeTranscript(doc);
  if (!transcript) return;
  if (busy) transcript.setAttribute("aria-busy", "true");
  else transcript.removeAttribute("aria-busy");
}
