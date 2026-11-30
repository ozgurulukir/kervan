/**
 * Reading `style.css` in a test (#788).
 *
 * The rule walker exists because a flat regex is not a parser: `[data-theme="x"] {
 * .row { opacity: .5 } }` is one pseudo-rule to `([^{}]+)\{([^}]*)\}`, which is
 * exactly the shape a per-theme override takes, and `content: "}"` closes a body
 * early. Braces inside strings and `url()` are skipped, and nesting is followed *and
 * resolved* — a rule nested under `.project-item.is-unopenable` is that row's rule
 * and has to be judged as one, or `& { opacity: .2 }` styles the row while matching
 * no selector at all.
 *
 * The colour maths composites alpha, because a translucent label measured as opaque
 * reported `rgba(224,224,224,.12)` — about 1.36:1 on screen — as 12.04:1. And it
 * parses, rather than splitting on digits: `rgba("#e0e0e0")` and `rgb(224 224 224 /
 * 12%)` both used to come back opaque black.
 */
export type CssRule = { selector: string; body: string; conditional: boolean };

/** Index of the `}` matching the `{` at `open`, skipping strings and `url()`. */
function endOfBlock(text: string, open: number): number {
  let depth = 1;
  let j = open + 1;
  let quote = "";
  let url = 0;
  while (j < text.length && depth > 0) {
    const c = text[j];
    // Braces inside a string or an unquoted url() are content, not structure:
    // `content: "}"` would otherwise close the body early and hide every declaration
    // after it.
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
  return j - 1;
}

/** `body` minus its own nested blocks — the declarations, and nothing else. */
function withoutBlocks(body: string): string {
  let out = "";
  let i = 0;
  while (i < body.length) {
    if (body[i] === "{") {
      i = endOfBlock(body, i) + 1;
    } else if (body[i] === '"' || body[i] === "'") {
      const end = body.indexOf(body[i], i + 1);
      out += body.slice(i, end === -1 ? body.length : end + 1);
      i = end === -1 ? body.length : end + 1;
    } else {
      out += body[i];
      i += 1;
    }
  }
  return out;
}

/** Commas that separate selectors, not arguments: `:not(.a, .b)` is one selector. */
function splitTopLevel(selector: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < selector.length; i += 1) {
    if (selector[i] === "(") depth += 1;
    else if (selector[i] === ")") depth -= 1;
    else if (selector[i] === "," && depth === 0) {
      parts.push(selector.slice(start, i).trim());
      start = i + 1;
    }
  }
  parts.push(selector.slice(start).trim());
  return parts.filter(Boolean);
}

/** CSS nesting, resolved against the enclosing rule (#788 round 14). */
function nest(selector: string, parent: string): string {
  return splitTopLevel(selector)
    .map((part) =>
      part.includes("&") ? part.replace(/&/g, parent) : `${parent} ${part}`,
    )
    .join(", ");
}

/**
 * Rules at every nesting depth with comments stripped, nesting already resolved, and
 * each `body` holding declarations only.
 */
export function cssRules(source: string): CssRule[] {
  const css = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const out: CssRule[] = [];
  const scan = (text: string, parent: string, conditional: boolean) => {
    let start = 0;
    let i = 0;
    while (i < text.length) {
      const open = text.indexOf("{", i);
      if (open === -1) return;
      const close = endOfBlock(text, open);
      const head = text.slice(start, open).trim();
      const body = text.slice(open + 1, close);
      if (head) {
        // `@media`/`@supports`/`@layer` are conditions, not selectors: their bodies hold
        // rules whose conditions are not evaluated here, so they are marked instead.
        const at = head.startsWith("@");
        const selector = !at && parent ? nest(head, parent) : head;
        out.push({
          selector,
          body: withoutBlocks(body),
          conditional: conditional || at,
        });
        scan(body, at ? parent : selector, conditional || at);
      }
      i = close + 1;
      start = i;
    }
  };
  scan(css, "", false);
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

export type Rgba = { r: number; g: number; b: number; a: number };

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
  if (!fn) throw new Error(`not a colour: ${value}`);
  const n = (fn[1].match(/[\d.]+/g) ?? []).map(Number);
  if (n.length < 3) throw new Error(`not a colour: ${value}`);
  const percent = /([\d.]+)%\s*(?:\/\s*)?$/.test(fn[1]);
  const alpha = n.length > 3 ? (percent ? n[3] / 100 : n[3]) : 1;
  return { r: n[0], g: n[1], b: n[2], a: alpha };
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
