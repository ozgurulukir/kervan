// Theme-token coverage regression test (web-theme-hygiene P0 audit finding
// F1). Parses public/style.css into the 13 theme blocks (`:root`, the 11
// `[data-theme="…"]` overrides, and the `:root:not([data-theme])` block
// nested inside the light `@media (prefers-color-scheme: light)`), collects
// every `var(--x)` reference from style.css AND app.js, and asserts each
// theme block defines every referenced token. This permanently guards the
// bug classes fixed on this branch: undefined `--warning` (JS fallback
// masked it 13/13), stray `var(--fg, inherit)`, and light-auto missing
// `--hover-overlay`/`--mermaid-bg` (inherited wrong white values from
// `:root`). Also pins `--shadow-lift` at 13/13 (the PR #74 precedent).
//
// Parser notes (both bit the first implementation attempt):
// - Selectors may be INDENTED (media-query nesting), so the block-open
//   regex must allow leading whitespace.
// - There is whitespace between the selector and `{`
//   (`[data-theme="nord"] {`), so `\{` must be preceded by `\s*`.
// - Blocks are closed by brace-depth tracking, not by a `}` line regex,
//   so nested `@media` braces close correctly.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PUB = join(__dirname, "..", "public");

interface ThemeBlock {
  name: string;
  startLine: number; // 0-based index of the selector line
  body: string; // declarations between the braces
}

async function loadInputs() {
  const [css, js] = await Promise.all([
    readFile(join(PUB, "style.css"), "utf8"),
    readFile(join(PUB, "app.js"), "utf8"),
  ]);
  return { css, js };
}

/** Collect every `var(--token)` reference across style.css and app.js. */
function collectRefs(css: string, js: string): Set<string> {
  const refs = new Set<string>();
  for (const src of [css, js]) {
    for (const m of src.matchAll(/var\((--[a-z-]+)/g)) refs.add(m[1]);
  }
  return refs;
}

/**
 * Parse style.css into theme blocks. Opens a block on any (possibly
 * indented) `[data-theme="…"] {` / `:root… {` selector line, then tracks
 * brace depth across subsequent lines to find the matching close.
 */
function parseThemeBlocks(css: string): ThemeBlock[] {
  const lines = css.split(/\r?\n/);
  const openRe = /^\s*(\[data-theme="([^"]+)"\]|:root[^\{]*?)\s*\{/;
  const blocks: ThemeBlock[] = [];
  let cur: { name: string; startLine: number; depth: number } | null = null;

  for (const [i, line] of lines.entries()) {
    if (cur) {
      for (const ch of line) {
        if (ch === "{") cur.depth++;
        else if (ch === "}") {
          cur.depth--;
          if (cur.depth === 0) {
            blocks.push({
              name: cur.name,
              startLine: cur.startLine,
              body: lines.slice(cur.startLine + 1, i).join("\n"),
            });
            cur = null;
            break;
          }
        }
      }
      continue;
    }
    const m = line.match(openRe);
    if (m) {
      cur = { name: (m[2] ?? m[1]).trim(), startLine: i, depth: 1 };
    }
  }
  // An unterminated block means the parser drifted (or style.css is broken).
  assert.equal(cur, null, "unterminated theme block — parser or CSS broken");
  return blocks;
}

/** Tokens *defined* (`--x:`) inside a block body. */
function definedTokens(body: string): Set<string> {
  const defined = new Set<string>();
  for (const m of body.matchAll(/(--[a-z-]+)\s*:/g)) defined.add(m[1]);
  return defined;
}

test("theme-token coverage: every theme block defines every referenced token", async () => {
  const { css, js } = await loadInputs();
  const blocks = parseThemeBlocks(css);
  const refs = collectRefs(css, js);

  // Exactly 13 theme blocks: :root + 11 [data-theme] + light-auto inside
  // the light @media. Guards against parser drift (indented/nested blocks
  // being missed) AND against themes being dropped.
  assert.equal(
    blocks.length,
    13,
    `expected 13 theme blocks, got ${blocks.length}: ${blocks.map((b) => b.name).join(", ")}`,
  );
  const names = new Set(blocks.map((b) => b.name));
  assert.ok(names.has(":root"), ":root block missing");
  assert.ok(
    names.has(":root:not([data-theme])"),
    "light-auto (:root:not([data-theme])) block missing",
  );
  assert.equal(
    [...names].filter((n) => !n.startsWith(":")).length,
    11,
    "expected 11 [data-theme] overrides",
  );

  // 30 distinct referenced tokens (style.css + app.js combined): the two
  // contrast tokens from #719 (--border-control, --on-accent) are referenced by
  // every control the primary palette draws, so every theme has to define them,
  // and the two #1083 layout scalars (--column-width, --composer-max-height)
  // are defined in every block too — the same stamp-every-block discipline the
  // --shadow-lift precedent set, so no theme can silently inherit a layout
  // value its neighbours overrode.
  assert.equal(
    refs.size,
    30,
    `expected 30 distinct referenced tokens, got ${refs.size}: ${[...refs].sort().join(", ")}`,
  );

  // THE core invariant: every referenced token is defined in every theme
  // block. No fallback smuggling (var(--warning,#f0ad4e)) allowed to mask
  // gaps — the reference itself must resolve per theme.
  const failures: string[] = [];
  for (const block of blocks) {
    const defined = definedTokens(block.body);
    for (const ref of refs) {
      if (!defined.has(ref))
        failures.push(`${block.name}: referenced ${ref} is not defined`);
    }
  }
  assert.deepEqual(
    failures,
    [],
    `undefined token gaps across theme blocks:\n  ${failures.join("\n  ")}`,
  );
});

test("theme-token coverage: --shadow-lift defined in all 13 blocks (PR #74 precedent)", async () => {
  const { css } = await loadInputs();
  const blocks = parseThemeBlocks(css);
  for (const block of blocks) {
    assert.ok(
      definedTokens(block.body).has("--shadow-lift"),
      `${block.name}: --shadow-lift missing (the PR #74 regression class)`,
    );
  }
});

test("theme-token coverage: guard tokens from this branch are present everywhere", async () => {
  const { css } = await loadInputs();
  const blocks = parseThemeBlocks(css);
  // The four tokens introduced by the hygiene pass, plus the two the
  // light-auto block was missing — all must be theme-complete, since the
  // core test only proves blocks define *referenced* tokens.
  const guardTokens = [
    "--warning",
    "--accent-overlay",
    "--overlay-strong",
    "--overlay-stronger",
  ];
  for (const block of blocks) {
    const defined = definedTokens(block.body);
    for (const t of guardTokens) {
      assert.ok(defined.has(t), `${block.name}: ${t} missing`);
    }
  }
  // --mermaid-bg must derive from --bg-secondary everywhere (was a
  // jarring hardcoded #ffffff in 8 of 13 themes).
  for (const block of blocks) {
    const m = block.body.match(/--mermaid-bg:\s*([^;]+);/);
    assert.ok(m, `${block.name}: --mermaid-bg missing`);
    assert.equal(
      m![1].trim(),
      "var(--bg-secondary)",
      `${block.name}: --mermaid-bg should be var(--bg-secondary), got ${m![1].trim()}`,
    );
  }
});

test("reduced-motion: ONE unified prefers-reduced-motion block collapses transitions/animations/scroll", async () => {
  const { css } = await loadInputs();
  // The unified block supersedes PR #74's partial caret/pulse/pill block.
  const blocks = [
    ...css.matchAll(/@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{/g),
  ];
  assert.equal(
    blocks.length,
    1,
    `expected exactly one prefers-reduced-motion block, got ${blocks.length}`,
  );
  const start = blocks[0].index!;
  const end = css.indexOf("}", css.indexOf("scroll-behavior: auto", start));
  const body = css.slice(start, end);
  assert.match(body, /transition:\s*none\s*!important/);
  assert.match(body, /animation:\s*none\s*!important/);
  assert.match(body, /scroll-behavior:\s*auto\s*!important/);
});

test("reduced-motion: JS smooth scrolls honor the same media query", async () => {
  const { js } = await loadInputs();
  // prefersReducedMotion() helper + its use at both JS smooth-scroll sites
  // (jumpToLatest scrollTo and the search-hit scrollIntoView).
  assert.match(
    js,
    /function prefersReducedMotion\(\)/,
    "prefersReducedMotion() helper missing from app.js",
  );
  const uses = [...js.matchAll(/prefersReducedMotion\(\)/g)].length;
  assert.ok(
    uses >= 3,
    `expected helper definition + 2 scroll sites, found ${uses} occurrences`,
  );
});
