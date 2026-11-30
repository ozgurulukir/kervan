/**
 * What the sidebar actually paints for an unopenable row (#788).
 *
 * Four static guards came before this one and each was defeated: matching selector
 * *spelling* (`is-unopenable`, `proj-unopenable`, `[aria-disabled]`) misses
 * `.project-item > span`, `[title]` and `:has(> span)`; listing the properties a fade
 * "is" (`opacity`, `filter: opacity()`) misses `-webkit-text-fill-color`,
 * `visibility`, `transform` and `background`; a presence-only assertion on
 * `color: var(--text)` is satisfied by a second `color:` two lines later; and ordering
 * the badge against the name lets the *name* be dimmed to 1.00:1 while both sink.
 *
 * So this renders the row and asks the DOM:
 *
 * 1. `Element.matches()` decides which rules reach the row, its label, the badge, or
 *    anything they sit inside — no marker list, no spelling to guess;
 * 2. properties that remove or composite ink are forbidden, and a custom property
 *    redefined on the row is refused by name (the sheet's variables are substituted
 *    textually, so a cascade-level override is invisible otherwise);
 * 3. the rendering is then *measured*: opacity, visibility, display, font-size and
 *    cursor off the cascade, the label's colour against the theme's own body text,
 *    and the badge's contrast against whatever is behind its own glyphs.
 *
 * jsdom does not resolve `var()`, so each theme's values are substituted into the
 * sheet first, and the theme is set on the document so a theme-qualified selector has
 * an ancestor to match.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { JSDOM } from "jsdom";

const PUBLIC = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../public",
);
const readPublic = (name: string) =>
  fs.readFileSync(path.join(PUBLIC, name), "utf8");
import {
  contrast,
  cssRules,
  normalizeColor,
  over,
  resolveVars,
  rgba,
  unescapeSelector,
} from "./cssSheet.test-helper.js";

/**
 * Declarations that remove or composite ink wherever they land. `font-size` and
 * `display` are deliberately absent: they are ordinary here (the badge is
 * `inline-block`, the path is 10 px), and shrinking or hiding is caught by the
 * computed values instead — read off the cascade rather than guessed from a name.
 */
const CUTS_INK =
  /^(opacity|filter|visibility|transform|mix-blend-mode|text-shadow|clip-path|mask|mask-image|content-visibility|text-indent|zoom|clip|-webkit-text-fill-color|-webkit-text-stroke)$/i;

/**
 * The same, for a rule that reaches the row or its label: a geometry that clips the
 * text is a way to hide it, and jsdom has no layout to notice. `background` is here for
 * pseudo-elements only — the label's own background is judged by measuring the contrast
 * of its text over it, which is stricter than forbidding the property.
 */
const HIDES_THE_LABEL =
  /^(width|height|max-height|max-width|overflow|overflow-x|overflow-y|background|background-image|content|display)$/i;

/**
 * Behind an `@media`/`@supports`, an ancestor may legitimately be *moved or hidden*:
 * the sidebar goes off-canvas under a width query, which is not a fade of this row.
 * Fading a surface — compositing ink — is never that, so those stay forbidden.
 */
const FADES_NOT_MOVES =
  /^(opacity|filter|mix-blend-mode|text-shadow|content-visibility|clip-path|mask|mask-image|-webkit-text-fill-color|-webkit-text-stroke)$/i;

export type RowAudit = {
  /** Rules that reach the row or what it sits inside and cut ink. */
  fading: string[];
  /** Read back off the cascade for the row, its label, its path and its badge. */
  computed: Record<
    string,
    {
      opacity: string;
      visibility: string;
      display: string;
      fontSize: string;
      cursor: string;
    }
  >;
  /** Contrast of the badge's text and of the row's name, against their surfaces. */
  badgeOnSurface: number;
  nameOnSurface: number;
  /** The theme's own body text on the same surface — the floor this row must reach. */
  bodyOnSurface: number;
  /** The theme's own body-text colour, which the name must still be painted in. */
  bodyText: string;
  /** The colour the name actually resolves to. */
  nameColor: string;
};

/**
 * Boot a minimal page holding one real unopenable row and audit it under `theme`.
 *
 * The markup comes from `projectsPanel.js`, so this cannot drift from the module: a
 * row that stops carrying the badge, or grows a wrapper, is audited as it is.
 */
/** `index.html`'s body, minus the scripts: only the element chain matters here. */
function markup(): string {
  const html = readPublic("index.html");
  const body = html.slice(html.indexOf("<body"), html.indexOf("</body>"));
  return body
    .replace(/<script[\s\S]*?<\/script>/gi, "")
    .replace(/<body[^>]*>/, "")
    .replace(/<div class="modal[\s\S]*$/i, "");
}

export function auditRow(
  css: string,
  theme: { name: string; vars: Record<string, string> },
  spec: { className: string; html: string; attrs?: Record<string, string> },
): RowAudit {
  const sheet = resolveVars(css, theme.vars);
  const attrs = Object.entries(spec.attrs ?? {})
    .map(([k, v]) => ` ${k}="${v}"`)
    .join("");
  // The ancestors come from `index.html`, not from a fixture: `.sidebar-section`,
  // `#sidebar` and `body` are all targets of real rules, and a hand-built chain
  // silently fails to match them — which is how `.sidebar-section .row { opacity }`
  // passed a previous version of this audit.
  const dom = new JSDOM(
    `<!doctype html><html><head><style>${sheet}</style></head>` +
      `<body>${markup()}<div class="${spec.className}" id="__row"${attrs}>` +
      `${spec.html}</div></body></html>`,
    { pretendToBeVisual: true },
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
  // Put it where the page puts it: inside `#project-list`.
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

  // The nodes whose legibility this row depends on, plus everything it sits inside:
  // a fade on an ancestor composites the badge just as surely as one on the badge.
  const owns = [row, name, path, badge];
  const watched: HTMLElement[] = [...owns];
  for (let up = row.parentElement; up; up = up.parentElement) watched.push(up);

  // A selector may spell a class with a CSS escape (`is-unopen\61 ble`), which is the
  // same class to a browser. jsdom's selector engine does not decode them.
  const reaches = (selector: string, nodes: HTMLElement[]) =>
    unescapeSelector(selector)
      .split(",")
      .map((s) => s.trim())
      .some((part) => {
        if (!part || part.startsWith("@")) return false;
        try {
          return nodes.some((node) => node.matches(part));
        } catch {
          return false;
        }
      });

  const propsIn = (body: string) =>
    body
      .split(";")
      .map((decl) => decl.split(":")[0]?.trim() ?? "")
      .filter(Boolean);

  const fading = cssRules(sheet)
    .filter((rule) => {
      // A pseudo-element is never returned by `Element.matches()`, so it is resolved by
      // its owner: a rule that paints a layer over the row is a rule about the row.
      const base = rule.selector.replace(
        /::?(before|after|first-line|first-letter|selection|backdrop)\b/gi,
        "",
      );
      return reaches(base, watched);
    })
    .filter((rule) => {
      const props = propsIn(rule.body);
      const paintsOver = /::?(before|after|selection|backdrop)/i.test(
        rule.selector,
      );
      const onTheRow = owns.some((node) => reaches(rule.selector, [node]));
      // Behind a conditional an ancestor may be moved or hidden — the off-canvas
      // drawer — but never faded.
      const narrow = rule.conditional && !onTheRow;
      if (
        props.some((prop) => (narrow ? FADES_NOT_MOVES : CUTS_INK).test(prop))
      ) {
        return true;
      }
      // A layer painted over the row is unmeasurable here (jsdom has no pseudo-element
      // box), so what it paints with is refused rather than judged.
      if (paintsOver && props.some((prop) => HIDES_THE_LABEL.test(prop)))
        return true;
      // Geometry that clips the label: `font-size: 1px`, `text-indent: -9999px`, a
      // 1px-wide box. There is no layout here to catch these by measurement.
      if (
        onTheRow &&
        reaches(rule.selector, [name]) &&
        props.some((prop) => HIDES_THE_LABEL.test(prop))
      ) {
        return true;
      }
      // A custom property redefined on the row *or anywhere above it* cannot be seen by
      // any of this: the sheet had its variables substituted textually before it was
      // parsed, so `--text: #4a4a4a` on `#sidebar` never reaches the label here while it
      // does in a browser. Refused by name, except where such properties live.
      const homes = /^(:root|\[data-theme=)/;
      return (
        !homes.test(rule.selector.trim()) &&
        props.some((prop) => prop.startsWith("--"))
      );
    })
    .map((rule) => rule.selector);

  const read = (node: HTMLElement) => {
    const style = getComputedStyle(node);
    return {
      opacity: style.opacity,
      visibility: style.visibility,
      display: style.display,
      fontSize: style.fontSize,
      cursor: style.cursor,
      color: style.color,
    };
  };

  // Whatever is actually behind the glyphs: the badge may carry its own background (a
  // filled `--red` chip puts body text on red at 2.10:1), and the active row's tint is
  // translucent over the sidebar. Both are composited, in order.
  const surfaceBehind = (node: HTMLElement) => {
    const layers: string[] = [];
    for (let up: HTMLElement | null = node; up; up = up.parentElement) {
      const bg = getComputedStyle(up).backgroundColor;
      if (bg && bg !== "transparent" && rgba(bg).a > 0) layers.push(bg);
    }
    let surface = "rgb(255, 255, 255)";
    for (const layer of layers.reverse()) surface = over(layer, surface);
    return surface;
  };

  return {
    fading,
    computed: Object.fromEntries(
      Object.entries({ row, name, path, badge }).map(([key, node]) => [
        key,
        read(node as HTMLElement),
      ]),
    ),
    badgeOnSurface: contrast(read(badge).color, surfaceBehind(badge)),
    nameOnSurface: contrast(read(name).color, surfaceBehind(name)),
    // The floor is body text on the *row's* surface. Measuring it behind the name
    // would let `background-color: var(--text)` on the label score 1.00:1 against
    // itself and pass.
    bodyOnSurface: contrast(
      normalizeColor(theme.vars["--text"] ?? "rgb(0, 0, 0)"),
      surfaceBehind(row),
    ),
    bodyText: theme.vars["--text"] ?? "rgb(0, 0, 0)",
    nameColor: read(name).color,
  };
}
