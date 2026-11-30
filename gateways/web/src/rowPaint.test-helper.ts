/**
 * What the sidebar actually paints for an unopenable row (#788).
 *
 * Five guards were defeated before this one, each in a different way: matching selector
 * *spelling* (`is-unopenable`, `aria-disabled`) misses `.project-item > span` and
 * `:has(> span)`; enumerating the properties a fade "is" missed `scale`, `-webkit-mask`,
 * `backdrop-filter` and then the next one; a presence-only assertion on
 * `color: var(--text)` is satisfied by a second `color:` two lines later; ordering the
 * badge against the name lets both sink; and a floor measured against the row's own
 * backdrop lets the row paint the backdrop.
 *
 * So this renders the row *into `index.html`'s own sidebar* and asks the DOM:
 *
 * 1. `Element.matches()` decides which rules reach the row, its label, its badge, or
 *    anything they sit inside — no marker list, no spelling to guess;
 * 2. those rules may declare only the properties in `rowPaintRules.test-helper.ts` —
 *    measured, bounded or inert, and named as such there — so a name nobody thought of
 *    fails by default rather than passing by default;
 * 3. the rendering is then *measured*: opacity, visibility, display, font-size,
 *    cursor, letter-spacing and border off the cascade, the label's colour against the
 *    theme's own body text, the badge against whatever is behind its own glyphs, and
 *    the row's backdrop against the one the theme declares for the sidebar;
 * 4. the whole audit runs a second time with `:hover`, `:active`, `:focus`,
 *    `:focus-visible` and `:focus-within` rewritten to a class nothing carries, because
 *    a dead row must look the same in every state — those pseudo-classes are false for
 *    `matches()` and invisible to spelling alike, so only the cascade can answer.
 *
 * jsdom does not resolve `var()`, so each theme's values are substituted into the sheet
 * first, and the theme is set on the document so a theme-qualified selector has an
 * ancestor to match.
 */
import { cssRules, rewriteHeads } from "./cssParse.test-helper.js";
import {
  contrast,
  normalizeColor,
  over,
  resolveVars,
  rgba,
  unescapeSelector,
} from "./cssSheet.test-helper.js";
import { boot, keyOf, type Spec } from "./rowPaintDom.test-helper.js";
import {
  INTERACTIVE,
  STATE_PROBE,
  declared,
  judgeRules,
  type Node as NodeKey,
} from "./rowPaintRules.test-helper.js";

type Theme = { name: string; vars: Record<string, string> };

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
  overflow: string;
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

/** One rendering of the row: the same measurements, taken once per cascade state. */
export type Reading = {
  /** Rules that reach the row and break the property contract, by selector. */
  violations: string[];
  /** Read back off the cascade — the row, its parts, and everything it sits in. */
  computed: Record<string, Style>;
  /** Keys of the nodes whose legibility this row depends on. */
  own: NodeKey[];
  /** Keys of the ancestors *inside* the sidebar: containers that may not clip it. */
  containers: string[];
  /** The backdrop the row actually sits on, and the one the theme declares. */
  surface: { measured: string; declared: string };
  badgeOnSurface: number;
  nameOnSurface: number;
  /** The theme's body text on the surface the theme declares — the floor. */
  bodyOnSurface: number;
  /** The theme's two text colours: the name must still be painted in the first. */
  bodyText: string;
  bodyDim: string;
  /** The page's declared font stack, which the label must not be swapped out of. */
  bodyFont: string;
  nameColor: string;
};

export type RowAudit = { resting: Reading; interactive: Reading };

function audit(css: string, theme: Theme, spec: Spec): Reading {
  // jsdom does not resolve `var()`, and this sheet is nothing but variables.
  const sheet = resolveVars(css, theme.vars);
  const { document, getComputedStyle, row, name, path, badge } = boot(
    sheet,
    theme,
    spec,
  );
  const own: Record<NodeKey, HTMLElement> = { row, name, path, badge };
  const ownKeys: NodeKey[] = ["row", "name", "path", "badge"];

  const watched: HTMLElement[] = [...ownKeys.map((k) => own[k])];
  // Everything the label sits in is watched, because a fade on an ancestor composites
  // the badge just as surely. Only what sits *inside* the sidebar is a container this
  // row needs to be scrolled — `body` clips to the viewport by design.
  const containerNodes: HTMLElement[] = [];
  const sidebar = document.querySelector<HTMLElement>("#sidebar");
  let up = row.parentElement;
  for (; up && up !== sidebar; up = up.parentElement) {
    watched.push(up);
    containerNodes.push(up);
  }
  const containers = containerNodes.map(keyOf);
  for (; up; up = up.parentElement) watched.push(up);
  const root = document.documentElement;
  // Everything the label can inherit from, except the element the theme blocks live on.
  const crowded = watched.filter((node) => node !== root);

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

  // Which nodes a selector reaches is a DOM question, so the tables live in the rules
  // helper and the answer comes from here.
  const reach = (selector: string) => ({
    watched: reaches(selector, watched),
    own: ownKeys.filter((k) => reaches(selector, [own[k]])),
    crowded: reaches(selector, crowded),
    container: reaches(selector, containerNodes),
  });
  const violations = judgeRules(cssRules(sheet), reach);

  const read = (node: HTMLElement): Style => {
    const style = getComputedStyle(node);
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
      overflow: style.overflow,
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
  };

  // Whatever is actually behind the glyphs: the badge may carry its own background (a
  // filled `--red` chip puts body text on red at 2.10:1), and the active row's tint is
  // translucent over the sidebar. Both are composited, in order.
  const surfaceBehind = (node: HTMLElement) => {
    const layers: string[] = [];
    for (let up: HTMLElement | null = node; up; up = up.parentElement) {
      const style = getComputedStyle(up);
      // A gradient or an image cannot be composited here, so a backdrop made of one is
      // refused instead of measured as if it were not there.
      if (style.backgroundImage && style.backgroundImage !== "none") {
        violations.push(
          `${keyOf(up)} — paints an image behind the row (${style.backgroundImage})`,
        );
      }
      const bg = style.backgroundColor;
      if (!bg || bg === "transparent") continue;
      if (rgba(bg).a > 0) layers.push(bg);
    }
    let surface = "rgb(255, 255, 255)";
    for (const layer of layers.reverse()) surface = over(layer, surface);
    return surface;
  };

  // The surface the theme *declares* for this row, composited in paint order from the
  // page colour up: body's `--bg`, the sidebar's `--bg-secondary`, and — only on the
  // active row — the translucent `--accent-overlay`. This is the part of the backdrop
  // the row does not control, which is what makes the floor below absolute rather than
  // a comparison of the row against itself.
  const page = over(
    normalizeColor(theme.vars["--bg"] ?? "#ffffff"),
    "rgb(255, 255, 255)",
  );
  const sidebarSurface = over(
    normalizeColor(theme.vars["--bg-secondary"] ?? "#ffffff"),
    page,
  );
  const active = spec.className.split(/\s+/).includes("active");
  const tint = active
    ? (theme.vars["--accent-overlay"] ?? "transparent")
    : "transparent";
  const declaredSurface = over(tint, sidebarSurface);

  // The page's own font stack, so a rule that swaps the label to a symbol font is
  // measured against the text the rest of the page is set in rather than against itself.
  const bodyFont =
    declared(
      cssRules(sheet).find((r) => r.selector === "body" && !r.conditional)
        ?.body ?? "",
    ).find((d) => d.prop === "font-family")?.value ?? "";

  const computed: Record<string, Style> = {};
  const seen = new Set<string>(ownKeys);
  for (const node of ownKeys) computed[node] = read(own[node]);
  for (const up of watched) {
    const key = keyOf(up);
    if (seen.has(key)) continue;
    seen.add(key);
    computed[key] = read(up);
  }

  return {
    violations,
    computed,
    own: ownKeys,
    containers,
    surface: { measured: surfaceBehind(row), declared: declaredSurface },
    badgeOnSurface: contrast(read(badge).color, surfaceBehind(badge)),
    nameOnSurface: contrast(read(name).color, surfaceBehind(name)),
    bodyOnSurface: contrast(
      normalizeColor(theme.vars["--text"] ?? "#000000"),
      declaredSurface,
    ),
    bodyText: theme.vars["--text"] ?? "#000000",
    bodyDim: theme.vars["--text-dim"] ?? "#000000",
    bodyFont,
    nameColor: read(name).color,
  };
}

/**
 * Audit the row twice: as it rests, and with every `:hover` replaced by a pseudo-class
 * that matches. `:hover` is invisible to `Element.matches()`, so no amount of selector
 * reading can tell what a hover rule paints — but the cascade can, if the state is
 * simulated rather than guessed.
 */
export function auditRow(css: string, theme: Theme, spec: Spec): RowAudit {
  // Every interactive state at once: `Element.matches()` is false for all of them, so
  // no selector walk can tell what they paint, and the cascade can — if they are
  // rewritten to a class no element carries, which keeps both the match and the
  // specificity.
  const interactiveSheet = rewriteHeads(css, (head) =>
    unescapeSelector(head).replace(INTERACTIVE, `:not(${STATE_PROBE})`),
  );
  return {
    resting: audit(css, theme, spec),
    interactive: audit(interactiveSheet, theme, spec),
  };
}
