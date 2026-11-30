/**
 * Reading `style.css` in a test (#788).
 *
 * The rule walker exists because a flat regex is not a parser: `[data-theme="x"] {
 * .row { opacity: .5 } }` is one pseudo-rule to `([^{}]+)\{([^}]*)\}`, which is
 * exactly the shape a per-theme override takes, and `content: "}"` closes a body
 * early. Braces inside strings and `url()` are skipped, and nesting is followed.
 *
 * The colour maths composites alpha, because a translucent label measured as opaque
 * reported `rgba(224,224,224,.12)` — about 1.6:1 on screen — as 12.04:1.
 */
/**
 * What the sidebar actually paints for an unopenable row (#788).
 *
 * Four static guards came before this one and each was defeated: matching selector
 * *spelling* (`is-unopenable`, `proj-unopenable`, `[aria-disabled]`) misses
 * `.project-item > span`, `[title]` and `:has(> span)`; listing the properties a fade
 * "is" (`opacity`, `filter: opacity()`) misses `-webkit-text-fill-color`,
 * `visibility`, `transform` and `background`; a presence-only assertion on
 * `color: var(--text)` is satisfied by a second `color:` two lines later; and a flat
 * regex cannot see a rule nested in `[data-theme="…"]`.
 *
 * So this asks the DOM instead:
 *
 * 1. the sheet is parsed at every depth (strings and `url()` respected) and
 *    `Element.matches()` decides which rules reach the row, its label, the badge, or
 *    anything they sit inside — no marker list, no spelling to guess;
 * 2. properties that remove or composite ink are forbidden, and a custom property
 *    redefined on the row is refused by name (the sheet's variables are substituted
 *    textually before parsing, so a cascade-level override is invisible otherwise);
 * 3. the rendering is then *measured*: opacity, visibility, display, font-size and
 *    cursor off the cascade, and the label's colour plus the badge's contrast against
 *    whatever is behind its own glyphs, with alpha composited — dropping alpha
 *    reported `rgba(224,224,224,.12)` as 12.04:1.
 *
 * jsdom does not resolve `var()`, so each theme's values are substituted into the
 * sheet first, and the theme is set on the document so that a theme-qualified
 * selector has an ancestor to match.
 */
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
      if (text[i] === "{") {
        let depth = 1;
        let j = i + 1;
        let quote = "";
        let url = 0;
        while (j < text.length && depth > 0) {
          const c = text[j];
          // Braces inside a string or an unquoted url() are content, not structure:
          // `content: "}"` would otherwise close the body early and hide every
          // declaration after it.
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
        if (selector) out.push({ selector, body, conditional });
        // `@media`/`@supports`/`@layer` bodies hold rules whose conditions are not
        // evaluated here; they are marked, and judged more narrowly below.
        walk(body, conditional || selector.startsWith("@"));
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

const valuesIn = (body: string) =>
  Object.fromEntries(
    [...body.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/gi)].map(([, k, v]) => [
      k,
      v.trim(),
    ]),
  );

/**
 * One entry per theme state: `:root`, each `[data-theme="…"]`, and the media-query
 * state `auto` uses on a light OS (which has no attribute at all, and is a theme like
 * any other — it was a tenth-of-the-way hole until it was enumerated here).
 */
export function themes(
  css: string,
): { name: string; vars: Record<string, string> }[] {
  const rules = cssRules(css);
  const root = rules.find((r) => r.selector === ":root");
  const base = valuesIn(root?.body ?? "");
  const named = rules
    .filter((r) => /^\[data-theme="[a-z-]+"\]$/.test(r.selector))
    .map((r) => ({
      name: r.selector.replace(/^\[data-theme="|"\]$/g, ""),
      vars: { ...base, ...valuesIn(r.body) },
    }));
  const autoLight = rules.find(
    (r) =>
      r.conditional &&
      /^:root:not\(\[data-theme\]\)$/.test(r.selector) &&
      Object.keys(valuesIn(r.body)).length > 0,
  );
  const auto = autoLight
    ? [{ name: "auto-light", vars: { ...base, ...valuesIn(autoLight.body) } }]
    : [];
  return [{ name: "default", vars: base }, ...named, ...auto];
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

/** `#e0e0e0` and `rgb(224, 224, 224)` are the same colour; compare them as such. */
export function normalizeColor(value: string): string {
  if (!value.startsWith("#")) return value.replace(/\s+/g, " ").toLowerCase();
  const hex = value.slice(1);
  const full =
    hex.length === 3
      ? [...hex].map((c) => c + c).join("")
      : hex.length === 6
        ? hex
        : hex.slice(0, 6);
  const n = [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16));
  return `rgb(${n[0]}, ${n[1]}, ${n[2]})`;
}

/** `rgb()`/`rgba()` → channels plus alpha, which is 1 when absent. */
export function rgba(value: string): {
  r: number;
  g: number;
  b: number;
  a: number;
} {
  const n = (value.match(/[\d.]+/g) ?? ["0", "0", "0"]).map(Number);
  return { r: n[0] ?? 0, g: n[1] ?? 0, b: n[2] ?? 0, a: n[3] ?? 1 };
}

/** `front` painted over `back`, both possibly translucent — sRGB, like a browser. */
export function over(front: string, back: string): string {
  const f = rgba(front);
  const b = rgba(back);
  const channel = (x: number, y: number) => Math.round(x * f.a + y * (1 - f.a));
  return `rgb(${channel(f.r, b.r)}, ${channel(f.g, b.g)}, ${channel(f.b, b.b)})`;
}

/**
 * WCAG 2.x contrast, both sides composited first: dropping alpha measures a
 * translucent label as if it were opaque, which reported `rgba(224,224,224,.12)` —
 * painted at about 1.6:1 — as 12.04:1.
 */
export function contrast(fg: string, bg: string): number {
  const lum = (rgb: string) => {
    const { r, g, b } = rgba(rgb);
    const [rl, gl, bl] = [r, g, b].map((c) => {
      // The linearisation is defined on the 0..1 channel. Feeding it 0..255 inflates
      // every ratio: #e0e0e0 on #16213e reads as 87.96:1 instead of 12.04:1.
      const s = c / 255;
      return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * rl + 0.7152 * gl + 0.0722 * bl;
  };
  const [a, b] = [lum(over(fg, bg)), lum(bg)].sort((x, y) => y - x);
  return (a + 0.05) / (b + 0.05);
}

/**
 * Every rule that styles a `:hover` state of this row, with the body it declares.
 *
 * The body matters as much as the selector: a hover rule that *exists* and carries
 * `:not(.active)` while painting `background: var(--hover-overlay)` puts the wash back,
 * which is the whole point of the rule being there.
 */
export function hoverRules(
  css: string,
  rowNodes: string[],
): { selector: string; body: string }[] {
  return cssRules(css)
    .filter((rule) => rule.selector.includes(":hover"))
    .filter((rule) =>
      rowNodes.some((needle) =>
        unescapeSelector(rule.selector).includes(needle),
      ),
    )
    .map((rule) => ({ selector: rule.selector, body: rule.body }));
}

/** A selector with CSS escapes decoded, so `is-unopen\61 ble` compares as written. */
export function unescapeSelector(selector: string): string {
  const escape = new RegExp("\\\\" + "([0-9a-f]{1,6})\\s?", "gi");
  return selector.replace(escape, (_, hex: string) =>
    String.fromCodePoint(parseInt(hex, 16)),
  );
}
