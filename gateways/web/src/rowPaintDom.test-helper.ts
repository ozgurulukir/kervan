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
import { JSDOM, VirtualConsole } from "jsdom";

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

/** `index.html`'s body, minus the scripts: only the element chain matters here. */
function markup(): string {
  const html = readPublic("index.html");
  const body = html.slice(html.indexOf("<body"), html.indexOf("</body>"));
  return body
    .replace(/<script[\s\S]*?<\/script>/gi, "")
    .replace(/<body[^>]*>/, "")
    .replace(/<div class="modal[\s\S]*$/i, "");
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
  // A stylesheet the DOM engine rejects is a stylesheet it will silently truncate, and
  // an audit over the surviving prefix is an audit of the wrong page.
  const sheetErrors: string[] = [];
  const virtualConsole = new VirtualConsole();
  virtualConsole.on("jsdomError", (error) => sheetErrors.push(error.message));
  const dom = new JSDOM(
    `<!doctype html><html><head><style>${sheet}</style></head>` +
      `<body>${markup()}<div class="${spec.className}" id="__row"${attrs}>` +
      `${spec.html}</div></body></html>`,
    { pretendToBeVisual: true, virtualConsole },
  );
  const { document, getComputedStyle } = dom.window;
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
  return { document, getComputedStyle, row, name, path, badge, sheetErrors };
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

export function readStyle(
  node: HTMLElement,
  style: CSSStyleDeclaration,
): Style {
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
