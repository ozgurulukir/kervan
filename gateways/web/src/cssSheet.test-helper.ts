/**
 * Reading the theme out of `style.css`, and the colour maths over it (#788).
 *
 * The parse lives in `cssParse.test-helper.ts`; this is what the values mean. Alpha is
 * composited, because a translucent label measured as opaque reported
 * `rgba(224,224,224,.12)` — about 1.36:1 on screen — as 12.04:1. And colours are
 * parsed rather than split on digits: `rgba("#e0e0e0")` and `rgb(224 224 224 / 12%)`
 * both used to come back opaque black.
 */
import { cssRules } from "./cssParse.test-helper.js";

export type { CssRule } from "./cssParse.test-helper.js";

/** The custom properties a rule body declares — `--text: #e0e0e0` → `{ "--text": "#e0e0e0" }`. */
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

type Rgba = { r: number; g: number; b: number; a: number };

/**
 * A colour → channels plus alpha. Parsed, not split on digits: `rgba("#e0e0e0")` used
 * to come back opaque black (so `contrast("#ffffff", "#000000")` read 1.00 instead of
 * 21.00), `transparent` came back opaque black, and `rgb(224 224 224 / 12%)` came back
 * with an alpha of 12. Anything that is not a colour throws, because a silently wrong
 * colour is a silently wrong contrast ratio.
 */
export function rgba(value: string): Rgba {
  const text = value.trim().toLowerCase();
  if (text === "transparent") return { r: 0, g: 0, b: 0, a: 0 };
  const hex = /^#([0-9a-f]{3,8})$/.exec(text);
  if (hex) {
    const digits =
      hex[1].length <= 4
        ? [...hex[1]].map((c) => c + c).join("")
        : hex[1].slice(0, 8);
    const [r, g, b] = [0, 2, 4].map((i) =>
      parseInt(digits.slice(i, i + 2), 16),
    );
    const a = digits.length === 8 ? parseInt(digits.slice(6, 8), 16) / 255 : 1;
    return { r, g, b, a };
  }
  const fn = /^rgba?\(([^)]*)\)$/.exec(text);
  // `rgba("#e0e0e0")` is not a colour anyone meant: harvesting its digits gave opaque
  // black, which is how `contrast("#ffffff", "#000000")` read 1.00.
  if (!fn || fn[1].includes("#")) throw new Error(`not a colour: ${value}`);
  // Split into tokens, not into digits: `rgb(90% 90% 90%)` is 229 on every channel,
  // and reading the percentages as 0..255 gave 90 — a colour nobody declared. Each
  // token carries its own unit, so `/ 50%` is half and `/ 0.5` is half too.
  const parts = fn[1].split(/[\s,/]+/).filter(Boolean);
  if (parts.length < 3) throw new Error(`not a colour: ${value}`);
  const channel = (token: string) => {
    const n = parseFloat(token);
    if (Number.isNaN(n)) throw new Error(`not a colour: ${value}`);
    return token.endsWith("%") ? (n * 255) / 100 : n;
  };
  const [r, g, b] = [channel(parts[0]), channel(parts[1]), channel(parts[2])];
  const raw = parts[3];
  const a =
    raw === undefined
      ? 1
      : raw.endsWith("%")
        ? parseFloat(raw) / 100
        : parseFloat(raw);
  return { r, g, b, a };
}

/** `#e0e0e0` and `rgb(224, 224, 224)` are the same colour; compare them as such. */
export function normalizeColor(value: string): string {
  const { r, g, b, a } = rgba(value);
  return a === 1 ? `rgb(${r}, ${g}, ${b})` : `rgba(${r}, ${g}, ${b}, ${a})`;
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
 * painted at about 1.36:1 — as 12.04:1.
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

/** A selector with CSS escapes decoded, so `is-unopen\61 ble` compares as written. */
export function unescapeSelector(selector: string): string {
  const escape = new RegExp("\\\\" + "([0-9a-f]{1,6})\\s?", "gi");
  return selector.replace(escape, (_, hex: string) =>
    String.fromCodePoint(parseInt(hex, 16)),
  );
}

/**
 * The surface a theme *declares* for the sidebar row, composited in paint order from the
 * page colour up: body's `--bg`, the sidebar's `--bg-secondary`, and — only on the active
 * row — the translucent `--accent-overlay` (#788).
 *
 * This is the part of the backdrop the row does not control, which is what makes the
 * audit's floor absolute rather than a comparison of the row against itself: a row that
 * paints its own background scores 1.00:1 against itself and passes everything.
 */
export function declaredSurfaceBehind(
  theme: { name: string; vars: Record<string, string> },
  className: string,
): string {
  const page = over(
    normalizeColor(theme.vars["--bg"] ?? "#ffffff"),
    "rgb(255, 255, 255)",
  );
  const sidebar = over(
    normalizeColor(theme.vars["--bg-secondary"] ?? "#ffffff"),
    page,
  );
  const active = className.split(/\s+/).includes("active");
  const tint = active
    ? (theme.vars["--accent-overlay"] ?? "transparent")
    : "transparent";
  return over(tint, sidebar);
}
