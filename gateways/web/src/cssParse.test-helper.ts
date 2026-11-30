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
  /**
   * The `@media` prelude this rule sits in, verbatim, or `""`. Two rules pair only inside
   * the *same* query: `#sidebar { visibility: hidden }` at one breakpoint is undone by
   * `.drawer-open` at that breakpoint, not by one at another (#788 round 18).
   */
  condition: string;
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
export function splitTopLevel(selector: string): string[] {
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
    condition: string,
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
        // evaluated here, so they are marked instead. `@media` is the only one that can
        // be judged: jsdom applies a matching query and skips a non-matching one, which
        // is what the drawer needs. `@supports` is never evaluated (it would `apply`
        // unconditionally and be measured nowhere), and `@container`, `@layer` and
        // `@scope` are not conditions at all, so a rule inside one of those is refused.
        const at = head.startsWith("@");
        const conditional = at && /^@media\b/i.test(head);
        const unresolved = at && !conditional;
        // Native nesting: `@media` inside a style rule carries that rule's declarations.
        // `.proj-name { @media all { color: … } }` is the label recoloured on every screen,
        // and reading it as a rule whose *selector* is `@media all` lost the declaration
        // entirely — the parent had no declarations left to judge and the synthetic rule
        // reached nothing (#788 round 18).
        const selector = at
          ? parent || head
          : parent
            ? nest(head, parent)
            : head;
        out.push({
          selector,
          body: withoutBlocks(body),
          conditional: known || conditional,
          unknown: unknown || unresolved,
          condition: conditional ? head : condition,
        });
        scan(
          body,
          at ? parent : selector,
          known || conditional,
          unknown || unresolved,
          conditional ? head : condition,
        );
      }
      i = close + 1;
      start = i;
    }
  };
  scan(css, "", false, false, "");
  return out;
}

/**
 * Rules at the top level of a sheet — what the DOM engine must come back with (#788).
 *
 * jsdom does not report a stylesheet it could not parse: no event fires, it just keeps
 * the prefix it understood. So "the engine accepted the sheet" cannot be asked; it can
 * only be *counted* — the engine's `cssRules.length` has to match the number of blocks
 * the sheet declares, and a sheet that lost four rules to a stray `}` is then visible.
 */
export function topLevelRules(source: string): number {
  const css = source.replace(/\/\*[\s\S]*?\*\//g, "");
  let start = 0;
  let i = 0;
  let count = 0;
  while (i < css.length) {
    const open = css.indexOf("{", i);
    if (open === -1) return count;
    const close = endOfBlock(css, open);
    if (css.slice(start, open).trim()) count += 1;
    i = close + 1;
    start = i;
  }
  return count;
}

/** `body` contains another block — a nested rule — and not just a `{` in a string. */
function hasBlock(body: string): boolean {
  let i = 0;
  while (i < body.length) {
    const c = body[i];
    if (c === '"' || c === "'") {
      const end = body.indexOf(c, i + 1);
      i = end === -1 ? body.length : end + 1;
    } else if (body.startsWith("url(", i)) {
      i = body.indexOf(")", i) + 1;
      if (i === 0) return false;
    } else if (c === "{") {
      return true;
    } else {
      i += 1;
    }
  }
  return false;
}

/**
 * The sheet with every *style-rule* head rewritten and every body left alone (#788).
 *
 * Rewriting the raw text instead was defeated by one escape — `:hove\\72` is `:hover`
 * to a browser and nothing to a regex — so the heads are decoded first and the
 * structure re-emitted. Two things are kept out of reach, and both cost a round to
 * learn: an at-rule prelude (`@media (hover: hover)` becomes an unparseable query if
 * `:hover` is rewritten inside it), and a comment — stripped before scanning, because a
 * brace in one shifts every block boundary, which is how round 16 emitted four stray `}`.
 * A head that still carries a brace throws instead, since jsdom would keep the rule and
 * match it against nothing, silently.
 */
export function rewriteHeads(
  source: string,
  rewrite: (head: string) => string,
): string {
  const css = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const scan = (text: string): string => {
    let out = "";
    let i = 0;
    while (i < text.length) {
      const open = text.indexOf("{", i);
      if (open === -1) return out + text.slice(i);
      const close = endOfBlock(text, open);
      const head = text.slice(i, open);
      const body = text.slice(open + 1, close);
      const at = head.trim().startsWith("@");
      const emitted = at ? head : rewrite(head);
      // A head is a prelude and cannot contain a brace. One that does means this scan —
      // or the rewrite it feeds — lost a block boundary, and jsdom will keep the rule
      // while quietly matching it against nothing, which is how four stray `}` made half
      // of this audit inert (#788 round 16). It raises no event and the rule count never
      // changes, so the only place this can be caught is on the text being emitted.
      if (/[{}]/.test(emitted))
        throw new Error(
          `a rule head cannot contain a brace: ${emitted.trim()}`,
        );
      const inner = hasBlock(body) ? scan(body) : body;
      out += `${emitted}{${inner}}`;
      i = close + 1;
    }
    return out;
  };
  return scan(css);
}

/**
 * `rewriteHeads`, then the check that it left the sheet's structure alone (#788 rounds
 * 17–18): same number of rules, same order, the same declarations and the same at-rule
 * flags. Heads are what the rewrite is *for*, so they are not compared here — a head that
 * carries a brace is refused before it is emitted instead.
 *
 * jsdom will not say whether any of that held: it reports nothing for the shape that
 * matters (a rule whose head carries a brace is kept, and matches nothing) and answers
 * with the same rule count either way, which is how four stray `}` in round 16 left the
 * interactive half of the audit reading a sheet in which part of the rules had gone inert.
 */
export function rewriteSelectors(
  source: string,
  rewrite: (head: string) => string,
): string {
  const rewritten = rewriteHeads(source, rewrite);
  const before = cssRules(source);
  const after = cssRules(rewritten);
  const drift = before.findIndex(
    (rule, i) =>
      !after[i] ||
      after[i].body !== rule.body ||
      after[i].conditional !== rule.conditional ||
      after[i].unknown !== rule.unknown,
  );
  if (drift !== -1 || before.length !== after.length)
    throw new Error(
      `the selector rewrite changed the sheet at rule ${drift === -1 ? after.length : drift}: ` +
        JSON.stringify({ before: before[drift], after: after[drift] }),
    );
  return rewritten;
}
