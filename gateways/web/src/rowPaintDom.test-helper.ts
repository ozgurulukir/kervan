/**
 * `index.html`'s own body, with one row appended where the module appends its rows
 * (#788).
 *
 * The ancestors are the page's, not a fixture: `.sidebar-section`, `#sidebar` and
 * `#project-list` are all targets of real rules, and a hand-built chain silently fails
 * to match them — which is how `.sidebar-section .row { opacity }` passed a previous
 * audit that had built its own `<div id="sidebar">`.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { JSDOM } from "jsdom";

export type Spec = {
  className: string;
  html: string;
  attrs?: Record<string, string>;
};

const PUBLIC = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../public",
);
const readPublic = (name: string) =>
  fs.readFileSync(path.join(PUBLIC, name), "utf8");

/** A stable name for a node in the audit output: `#project-list`, `.sidebar-section`. */
export const keyOf = (el: HTMLElement) =>
  el.id
    ? `#${el.id}`
    : el.classList.length
      ? `.${el.classList[0]}`
      : el.tagName.toLowerCase();

/**
 * `index.html`'s body, minus the scripts: only the element chain matters here.
 *
 * Parsed, not regex-stripped. A tag regex is not a sanitizer - it cannot see a
 * script end tag carrying an attribute, and removing one block can re-form
 * another - which is what CodeQL reports as js/bad-tag-filter and
 * js/incomplete-multi-character-sanitization. The parse drops the `<body>`
 * wrapper for free, and the modal subtree stays out of the paint audit.
 */
function markup(): string {
  const doc = new JSDOM(readPublic("index.html")).window.document;
  for (const script of doc.querySelectorAll("script")) script.remove();
  const body = doc.body.innerHTML;
  const modal = body.indexOf('<div class="modal');
  return modal === -1 ? body : body.slice(0, modal);
}

/** The real page, with one row appended where the module appends its rows. */
export function boot(
  sheet: string,
  theme: { name: string; vars: Record<string, string> },
  spec: Spec,
) {
  const attrs = Object.entries(spec.attrs ?? {})
    .map(([k, v]) => ` ${k}="${v}"`)
    .join("");
  const dom = new JSDOM(
    `<!doctype html><html><head><style>${sheet}</style></head>` +
      `<body>${markup()}<div class="${spec.className}" id="__row"${attrs}>` +
      `${spec.html}</div></body></html>`,
    { pretendToBeVisual: true },
  );
  const { document, getComputedStyle } = dom.window;
  // What the engine made of the sheet it was given. jsdom raises no event for a sheet it
  // cannot fully parse and keeps the rules it understood, so this is the one thing it
  // will answer: how many rules came back.
  const parsed = document.styleSheets[0]?.cssRules.length ?? 0;
  // A theme is an ancestor attribute, and `Element.matches()` needs it present: without
  // this, `[data-theme="catppuccin-latte"] .is-unopenable { … }` — the flat spelling,
  // which is how nearly every rule in this sheet is written — matches nothing.
  if (theme.name !== "default" && theme.name !== "auto-light") {
    document.documentElement.dataset.theme = theme.name;
  }
  const row = document.querySelector<HTMLElement>(".project-item");
  if (!row) throw new Error(`no .project-item rendered for ${spec.className}`);
  // Put it where the page puts it: inside `#project-list`, inside `.sidebar-section`,
  // inside `#sidebar`. A hand-built chain silently fails to match rules aimed at those
  // ancestors — which is how `.sidebar-section .row { opacity }` passed a previous
  // audit.
  const list = document.querySelector<HTMLElement>("#project-list");
  if (!list) throw new Error("index.html lost #project-list");
  list.appendChild(row);
  const name = row.querySelector<HTMLElement>(".proj-name");
  const path = row.querySelector<HTMLElement>(".proj-path");
  const badge = row.querySelector<HTMLElement>(".proj-unopenable");
  if (!name || !path || !badge) {
    throw new Error(
      "the row lost one of .proj-name / .proj-path / .proj-unopenable",
    );
  }
  return { document, getComputedStyle, row, name, path, badge, parsed };
}

export type Style = {
  opacity: string;
  color: string;
  visibility: string;
  display: string;
  fontSize: string;
  cursor: string;
  letterSpacing: string;
  fontFamily: string;
  backgroundImage: string;
  borderWidth: string;
  borderStyle: string;
  borderColor: string;
  borderLeftWidth: string;
  borderRightWidth: string;
  borderTopWidth: string;
  borderBottomWidth: string;
  overflow: string;
  overflowX: string;
  overflowY: string;
  outlineWidth: string;
  /** The properties that paint the row somewhere else, or into nothing. */
  transform: string;
  scale: string;
  translate: string;
  rotate: string;
  filter: string;
  clipPath: string;
  maskImage: string;
  contentVisibility: string;
  contain: string;
  zoom: string;
  lineHeight: string;
  wordSpacing: string;
  width: string;
  height: string;
  maxHeight: string;
  marginTop: string;
  marginBottom: string;
  marginLeft: string;
  marginRight: string;
  paddingTop: string;
  paddingBottom: string;
  paddingLeft: string;
  paddingRight: string;
};

export function readStyle(style: CSSStyleDeclaration): Style {
  return {
    opacity: style.opacity,
    color: style.color,
    visibility: style.visibility,
    display: style.display,
    fontSize: style.fontSize,
    cursor: style.cursor,
    letterSpacing: style.letterSpacing,
    fontFamily: style.fontFamily,
    backgroundImage: style.backgroundImage,
    borderWidth: style.borderWidth,
    borderStyle: style.borderStyle,
    borderColor: style.borderColor,
    borderLeftWidth: style.borderLeftWidth,
    borderRightWidth: style.borderRightWidth,
    borderTopWidth: style.borderTopWidth,
    borderBottomWidth: style.borderBottomWidth,
    overflow: style.overflow,
    overflowX: style.overflowX,
    overflowY: style.overflowY,
    outlineWidth: style.outlineWidth,
    // `transform` and `filter` are never read anywhere else: a `scale(0)` on any node
    // between the page and the row hides it without touching a single measurable
    // property, and `MOVES` lets a drawer be translated on purpose (#788 round 17).
    transform: style.transform,
    scale: style.scale,
    translate: style.translate,
    rotate: style.rotate,
    filter: style.filter,
    clipPath: style.clipPath,
    maskImage: style.maskImage,
    contentVisibility: style.contentVisibility,
    contain: style.contain,
    zoom: style.zoom,
    lineHeight: style.lineHeight,
    wordSpacing: style.wordSpacing,
    width: style.width,
    height: style.height,
    maxHeight: style.maxHeight,
    marginTop: style.marginTop,
    marginBottom: style.marginBottom,
    marginLeft: style.marginLeft,
    marginRight: style.marginRight,
    paddingTop: style.paddingTop,
    paddingBottom: style.paddingBottom,
    paddingLeft: style.paddingLeft,
    paddingRight: style.paddingRight,
  };
}

/**
 * What each of these must be on every node between the page and the row. `""` means the
 * engine does not support the property, which is not a failure; the rest are the values
 * that move, shrink or clip the box the label is painted into.
 */
const PAINT_DEFAULTS: Record<string, string[]> = {
  transform: ["none", ""],
  scale: ["none", ""],
  translate: ["none", ""],
  rotate: ["none", ""],
  filter: ["none", ""],
  clipPath: ["none", ""],
  maskImage: ["none", ""],
  contentVisibility: ["visible", ""],
  contain: ["none", ""],
  zoom: ["1", ""],
};

/**
 * Where each node ends up painting, as opposed to how it is painted (#788 round 17).
 *
 * `transform`, `filter`, `clip-path`, `contain` and `zoom` on any node between the page
 * and the row can move it off the screen or paint it into nothing while every measured
 * property stays exactly as it was. The rules pass refuses them by name outside an
 * at-rule; inside one it lets an ancestor *move* (the drawer translates itself), so what
 * the property actually did is the only honest test.
 */
export function displacedInk(computed: Record<string, Style>): string[] {
  const found: string[] = [];
  for (const [node, style] of Object.entries(computed)) {
    for (const [key, allowed] of Object.entries(PAINT_DEFAULTS)) {
      const value = style[key as keyof Style];
      if (allowed.includes(value)) continue;
      found.push(`${node} — paints the row somewhere else (${key}: ${value})`);
    }
  }
  return found;
}
