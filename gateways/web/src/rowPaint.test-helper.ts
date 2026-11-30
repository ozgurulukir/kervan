/**
 * What the sidebar actually paints for an unopenable row (#788).
 *
 * The static version of this check was wrong four rounds running, each time for the
 * same reason: it asked "which rules look like they are about this row?" by matching
 * selector *spelling* (`is-unopenable`, `proj-unopenable`, `[aria-disabled]`) and by
 * listing the properties a fade "is" (`opacity`, `filter: opacity()`). Round 11 then
 * got a real 2.00:1 badge past it with `.project-item > span { opacity: .25 }`, a
 * whole-row fade past it with `:has(> span)`, red badge text past it with
 * `.project-item.is-unopenable span { color: var(--red) }` — which wins on specificity
 * — and a second `color:` in the same body past a presence-only assertion.
 *
 * Enumerating spellings cannot converge, so this asks the DOM instead:
 *
 * 1. every rule in the sheet is parsed, nested or not, and `Element.matches()` decides
 *    whether it reaches the row, its label or the badge — no marker list;
 * 2. the properties that remove or composite ink are forbidden on anything the row
 *    sits inside, so a fade is caught by what it does, not by what it is called;
 * 3. the badge's colour is *measured* against its real background in every theme and
 *    required to be no worse than the row's own name, so `--text-dim`, a duplicated
 *    `color:` or a filled background cannot pass while the assertion is satisfied.
 *
 * jsdom does not resolve `var()`, so each theme's tokens are substituted into the
 * sheet before it is parsed. Everything else (`opacity`, `visibility`, `font-size`,
 * computed colour) is read back from the live cascade.
 */
import { JSDOM } from "jsdom";

/** Rules, at every nesting depth, with comments stripped. */
export function cssRules(
  source: string,
): { selector: string; body: string; conditional: boolean }[] {
  const css = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const out: { selector: string; body: string; conditional: boolean }[] = [];
  const walk = (text: string, conditional: boolean) => {
    let start = 0;
    let i = 0;
    while (i < text.length) {
      const ch = text[i];
      if (ch === "{") {
        let depth = 1;
        let j = i + 1;
        let quote = "";
        let url = 0;
        while (j < text.length && depth > 0) {
          const c = text[j];
          // Braces inside a string or an unquoted url() are content, not structure:
          // `content: "}"` and `url(data:image/svg+xml,<svg/>)` would otherwise close
          // the body early and hide every declaration after them.
          if (quote) {
            if (c === "\\") j += 1;
            else if (c === quote) quote = "";
          } else if (url > 0) {
            if (c === ")") url -= 1;
          } else if (c === '"' || c === "'") {
            quote = c;
          } else if (text.startsWith("url(", j)) {
            url += 1;
            j += 3;
          } else if (c === "{") {
            depth += 1;
          } else if (c === "}") {
            depth -= 1;
          }
          j += 1;
        }
        const selector = text.slice(start, i).trim();
        const body = text.slice(i + 1, j - 1);
        // `@media`/`@supports`/`@layer` bodies hold rules whose conditions are not
        // evaluated here. Those are scanned over the row's own nodes only: an
        // unrelated mobile rule for an ancestor (`#sidebar` goes off-canvas under a
        // width query) must not be read as a fade of this row, while a fade of the
        // row hidden behind a media query still counts.
        const grouped = selector.startsWith("@");
        if (selector)
          out.push({ selector, body, conditional: conditional || grouped });
        walk(body, conditional || grouped);
        i = j;
        start = j;
        continue;
      }
      i += 1;
    }
  };
  walk(css, false);
  return out;
}

/** One entry per theme: `:root` alone, then each `[data-theme="…"]` over its root. */
export function themes(
  css: string,
): { name: string; vars: Record<string, string> }[] {
  const rules = cssRules(css);
  const tokensIn = (body: string) =>
    Object.fromEntries(
      [...body.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/gi)].map(([, k, v]) => [
        k,
        v.trim(),
      ]),
    );
  const root = rules.find((r) => r.selector === ":root");
  const base = tokensIn(root?.body ?? "");
  const named = rules
    .filter((r) => /^\[data-theme="[a-z-]+"\]$/.test(r.selector))
    .map((r) => ({
      name: r.selector.replace(/^\[data-theme="|"\]$/g, ""),
      vars: { ...base, ...tokensIn(r.body) },
    }));
  return [{ name: "default", vars: base }, ...named];
}

/** `var(--x)` and `var(--x, fallback)` replaced by the theme's literal value. */
export function resolveVars(css: string, vars: Record<string, string>): string {
  let out = css;
  for (let pass = 0; pass < 4; pass += 1) {
    const next = out.replace(
      /var\(\s*(--[a-z0-9-]+)\s*(?:,\s*([^()]*))?\)/gi,
      (whole, key: string, fallback?: string) => vars[key] ?? fallback ?? whole,
    );
    if (next === out) break;
    out = next;
  }
  return out;
}

/** Properties that lighten, hide, shrink or recolor ink rather than place it. */
/**
 * Declarations that remove or composite ink wherever they land. `font-size` and
 * `display` are deliberately absent: they are ordinary here (the badge is
 * `inline-block`, the path is 10 px), and shrinking or hiding is caught by the
 * computed values instead — which is the point, because those are read off the
 * cascade rather than guessed from a property name.
 */
const CUTS_INK =
  /^(opacity|filter|visibility|transform|mix-blend-mode|text-shadow|clip-path|mask|mask-image|-webkit-text-fill-color|-webkit-text-stroke)$/i;

/** WCAG 2.x relative luminance ratio between two `rgb()` strings. */
export function contrast(fg: string, bg: string): number {
  const lum = (rgb: string) => {
    const [r, g, b] = (rgb.match(/[\d.]+/g) ?? ["0", "0", "0"])
      .slice(0, 3)
      .map(Number)
      .map((c) => {
        const s = c / 255;
        return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
      });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const [a, b] = [lum(fg), lum(bg)].sort((x, y) => y - x);
  return (a + 0.05) / (b + 0.05);
}

export type RowAudit = {
  /** Rules that reach the row, its label, its path or the badge and cut ink. */
  fading: string[];
  /** `opacity`/`visibility`/`font-size` read back off the cascade for those nodes. */
  computed: Record<
    string,
    { opacity: string; visibility: string; fontSize: string }
  >;
  /** Contrast of the badge's text, and of the row's name, against the surface. */
  badgeOnSurface: number;
  nameOnSurface: number;
};

/**
 * Boot a minimal page holding one real unopenable row and audit it under `theme`.
 *
 * The row markup is supplied by the caller (it comes from `projectsPanel.js`), so
 * this cannot drift from the module: a row that stops carrying the badge, or grows a
 * wrapper, is audited as it is.
 */
export function auditRow(
  css: string,
  theme: { name: string; vars: Record<string, string> },
  spec: { className: string; html: string; attrs?: Record<string, string> },
): RowAudit {
  const sheet = resolveVars(css, theme.vars);
  // The row is rebuilt with the attributes the page gives it, because a rule can key
  // on any of them: `[aria-disabled]` and `[title]` are both set on this row in
  // production, and a guard that only knows the class would miss them.
  const attrs = Object.entries(spec.attrs ?? {})
    .map(([k, v]) => ` ${k}="${v}"`)
    .join("");
  const dom = new JSDOM(
    `<!doctype html><html><head><style>${sheet}</style></head>` +
      `<body><div id="sidebar"><div id="project-list">` +
      `<div class="${spec.className}"${attrs}>${spec.html}</div>` +
      `</div></div></body></html>`,
    { pretendToBeVisual: true },
  );
  const { document, getComputedStyle } = dom.window;
  const item = document.querySelector<HTMLElement>(".project-item");
  if (!item) throw new Error(`no .project-item rendered for ${spec.className}`);
  const row = item;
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
  const watched: HTMLElement[] = [row, name, path, badge];
  for (let up = row.parentElement; up; up = up.parentElement) watched.push(up);

  const owns = [row, name, path, badge];
  // A selector may spell a class with a CSS escape (`is-unopen\61 ble`), which is the
  // same class to a browser. jsdom's selector engine does not decode them, so they are
  // decoded here — otherwise a fade is one backslash away from being invisible.
  const unescape = (selector: string) =>
    selector.replace(/\\([0-9a-f]{1,6})\s?/gi, (_, hex: string) =>
      String.fromCodePoint(parseInt(hex, 16)),
    );

  const reaches = (selector: string, nodes: HTMLElement[]) => {
    const parts = unescape(selector)
      .split(",")
      .map((s) => s.trim());
    return parts.some((part) => {
      if (!part || part.startsWith("@")) return false;
      try {
        return nodes.some((node) => node.matches(part));
      } catch {
        return false;
      }
    });
  };

  const fading = cssRules(sheet)
    .filter((rule) => reaches(rule.selector, rule.conditional ? owns : watched))
    .filter((rule) =>
      rule.body
        .split(";")
        .map((decl) => decl.split(":")[0]?.trim() ?? "")
        .some((prop) => CUTS_INK.test(prop)),
    )
    .map((rule) => rule.selector);

  const read = (node: HTMLElement) => {
    const style = getComputedStyle(node);
    return {
      opacity: style.opacity,
      visibility: style.visibility,
      display: style.display,
      fontSize: style.fontSize,
      color: style.color,
    };
  };

  // Whatever is actually behind the glyphs: the badge may carry its own background (a
  // filled `--red` chip puts `--text` on red at 2.10:1), so the walk starts at the node
  // whose text is being measured, not at the row.
  const surfaceBehind = (node: HTMLElement) => {
    for (let up: HTMLElement | null = node; up; up = up.parentElement) {
      const bg = getComputedStyle(up).backgroundColor;
      if (bg && bg !== "transparent" && !/rgba\(0, 0, 0, 0\)/.test(bg))
        return bg;
    }
    return "rgb(0, 0, 0)";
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
  };
}
