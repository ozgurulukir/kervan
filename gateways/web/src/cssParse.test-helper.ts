/**
 * Parsing `style.css` (#788).
 *
 * A flat regex is not a parser: `[data-theme="x"] { .row { opacity: .5 } }` is one
 * pseudo-rule to `([^{}]+)\{([^}]*)\}`, which is exactly the shape a per-theme
 * override takes, and `content: "}"` closes a body early. Braces inside strings and
 * `url()` are skipped, nesting is resolved against the enclosing rule — `& { opacity:
 * .2 }` is that row's rule, not a selector that matches nothing — and an at-rule is
 * classified, because `@media` is a condition a browser resolves at every viewport
 * while `@layer` and `@container` are not the same thing at all.
 */
export type CssRule = {
  selector: string;
  body: string;
  /** Inside `@media`/`@supports`: the sidebar may leave the flow here (the drawer). */
  conditional: boolean;
  /** Inside an at-rule this audit cannot evaluate — `@container`, `@layer`, `@scope`. */
  unknown: boolean;
};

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
  const scan = (
    text: string,
    parent: string,
    known: boolean,
    unknown: boolean,
  ) => {
    let start = 0;
    let i = 0;
    while (i < text.length) {
      const open = text.indexOf("{", i);
      if (open === -1) return;
      const close = endOfBlock(text, open);
      const head = text.slice(start, open).trim();
      const body = text.slice(open + 1, close);
      if (head) {
        // An at-rule is not a selector: its body holds rules whose conditions are not
        // evaluated here, so they are marked instead. Only `@media` and `@supports` are
        // conditions a browser resolves the same way at every viewport — `@container`,
        // `@layer` and `@scope` are either always-on or query a box jsdom does not
        // measure, and jsdom does not apply them at all, so a rule inside one is
        // invisible to every measurement below.
        const at = head.startsWith("@");
        const conditional = at && /^@(media|supports)\b/i.test(head);
        const unresolved = at && !conditional;
        const selector = !at && parent ? nest(head, parent) : head;
        out.push({
          selector,
          body: withoutBlocks(body),
          conditional: known || conditional,
          unknown: unknown || unresolved,
        });
        scan(
          body,
          at ? parent : selector,
          known || conditional,
          unknown || unresolved,
        );
      }
      i = close + 1;
      start = i;
    }
  };
  scan(css, "", false, false);
  return out;
}

/**
 * The sheet with every rule head rewritten and every body left alone (#788).
 *
 * Rewriting the raw text instead was defeated by one escape — `:hove\\72` is `:hover`
 * to a browser and nothing to a regex — so the heads are decoded first and the
 * structure is re-emitted rather than patched in place.
 */
export function rewriteHeads(
  source: string,
  rewrite: (head: string) => string,
): string {
  const scan = (text: string): string => {
    let out = "";
    let i = 0;
    while (i < text.length) {
      const open = text.indexOf("{", i);
      if (open === -1) return out + text.slice(i);
      const close = endOfBlock(text, open);
      const head = text.slice(i, open);
      const body = text.slice(open + 1, close);
      // A body holding another block is a nested rule (@media) or CSS nesting; either
      // way its heads need rewriting too, and a body of declarations must not be.
      out += `${rewrite(head)}{${body.includes("{") ? scan(body) : body}}`;
      i = close + 1;
    }
    return out;
  };
  return scan(source);
}
