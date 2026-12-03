/**
 * Selector machinery for the row audit (#788): what a selector *is*, before any rule that
 * uses it is judged.
 *
 * Kept apart from `rowPaintRules.test-helper.ts` because these are answers about text —
 * which pseudo-classes mean "interactive", which part of a selector carries its position,
 * what a `@keyframes` step is — while that file answers questions about properties and the
 * cascade. Rounds 17–18 turned most of these from names into parsers: `:nth-last-child(2)`
 * and `:has(+ .x)` are position too, and a selector the engine cannot parse is not a
 * selector that reaches nothing.
 */
/** `@keyframes` steps: `0%`, `to`, `from` — not selectors, so they reach nothing. */
export const KEYFRAME_STEP = /^(from|to|[\d.]+%)$/i;

/**
 * The selector without what made it positional: `:nth-child(n + 6)` → nothing, and
 * everything from the first `+`/`~` on is dropped, so the question becomes whether the
 * anchor reaches the row at all. `:nth-child` is stripped before the split because its
 * own argument contains a `+`.
 */
/** `:nth-child(2n + 1)`, `:first-of-type`: the argument is a position. */
const POSITIONAL_PSEUDO = /^(?:nth|first|last|only)-[a-z-]+$/i;
/** `:has(+ .project-item)` asks about a sibling, so the element itself is the anchor. */
const SIBLING_PSEUDO = /^has$/i;

/**
 * Drop the positional pseudo-classes from `selector`.
 *
 * A scan, not a chain of `String.replace` passes: a regex that removes
 * `:not(...)` can be re-formed by its own output and cannot see a nested
 * argument, so the chain is an incomplete sanitizer by construction (CodeQL
 * js/incomplete-multi-character-sanitization). Walking the string once, and
 * skipping a balanced argument list, removes every occurrence and leaves
 * nothing to reassemble. An empty `:not()`/`:is()`/`:where()` says nothing
 * about position either; one with arguments does.
 */
function stripPositionalPseudo(selector: string): string {
  let out = "";
  for (let i = 0; i < selector.length; i += 1) {
    if (selector[i] !== ":") {
      out += selector[i];
      continue;
    }
    let j = i + 1;
    while (j < selector.length && /[\w-]/.test(selector[j])) j += 1;
    const name = selector.slice(i + 1, j);
    let args: string | null = null;
    if (selector[j] === "(") {
      let depth = 0;
      let k = j;
      for (; k < selector.length; k += 1) {
        if (selector[k] === "(") depth += 1;
        else if (selector[k] === ")") {
          depth -= 1;
          if (depth === 0) break;
        }
      }
      args = selector.slice(j + 1, k);
      j = k + 1;
    }
    const drop =
      POSITIONAL_PSEUDO.test(name) ||
      (args !== null && SIBLING_PSEUDO.test(name)) ||
      (args !== null && !args.trim() && /^(?:not|is|where)$/i.test(name));
    if (!drop) out += selector.slice(i, j);
    i = j - 1;
  }
  return out;
}

export function positionAnchor(selector: string): string {
  // `:nth-last-child(2)` is position too, and its `n + 2` argument is why the split
  // below walks depth instead of scanning for the first `+` (#788 round 18).
  const stripped = stripPositionalPseudo(selector);
  let depth = 0;
  for (let i = 0; i < stripped.length; i += 1) {
    const char = stripped[i];
    if (char === "(") depth += 1;
    else if (char === ")") depth -= 1;
    else if ((char === "+" || char === "~") && depth === 0)
      return stripped.slice(0, i).trim();
  }
  // A truncated chain ends on a combinator — `.stream-segment >` — which no engine can
  // match. The element it asks about is the one before it.
  return stripped.replace(/[>+~\s]+$/, "").trim();
}

/**
 * A class no element carries, so `:not(.kervan-interactive-state)` matches everything — and
 * `:not()` takes its argument's specificity, so the rewritten state resolves through the
 * cascade exactly as the real one would. Without the dot it is a *type* selector,
 * `:not(kervan-hover-probe)`, worth (0,0,1): a hover rule would silently lose to the
 * rule it is meant to override and the second pass would measure the at-rest styles.
 */
export const STATE_PROBE = ".kervan-interactive-state";

/** The interactive states a browser reaches without a class: all of them are rendered. */
export const INTERACTIVE =
  /:(hover|active|focus-within|focus-visible|focus)\b/gi;

export const PSEUDO_AT =
  "::?(before|after|first-line|first-letter|selection|backdrop|marker|placeholder|file-selector-button)\\b";
export const PSEUDO = new RegExp(PSEUDO_AT, "gi");
export const IS_PSEUDO = new RegExp(PSEUDO_AT, "i");
