/**
 * The projects sidebar, extracted from app.js (#788).
 *
 * The rule under test is the one that made the extraction worth doing: a row is a
 * promise that a tab can be opened, and a registered project whose directory is
 * gone cannot be — the gateway refuses that workspace *after* the handshake, so
 * the pre-#788 row produced a parked tab and a journal line that read like an
 * unexplained refusal. `projectsList` now reports `exists`, and a row that cannot
 * be opened says so, in text, and has no click handler at all.
 *
 * `reconnectControl.test.ts` is the model: the bundle is loaded alone, with a
 * stand-in DOM, so these assertions are about this file's behaviour and not about
 * app.js.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "fs";
import * as path from "path";
import * as vm from "vm";
import { fileURLToPath } from "url";

const here = path.dirname(fileURLToPath(import.meta.url));
const publicDir = path.resolve(here, "../public");

interface Row {
  className: string;
  innerHTML: string;
  title: string;
  onclick: (() => void) | null;
  dataset: Record<string, string>;
  attrs: Record<string, string>;
  setAttribute(k: string, v: string): void;
}

type Project = {
  id: string;
  cwd: string;
  description?: string;
  exists?: boolean;
};

function loadPanel(opts: { activeTab?: string; homeTab?: boolean } = {}) {
  const rows: Row[] = [];
  const listEl = {
    children: rows,
    set innerHTML(_v: string) {
      rows.length = 0;
    },
    get innerHTML() {
      return "";
    },
    appendChild(el: Row) {
      rows.push(el);
      return el;
    },
  };
  const opened: Project[] = [];
  let homes = 0;

  const makeEl = (): Row => {
    const attrs: Record<string, string> = {};
    return {
      className: "",
      innerHTML: "",
      title: "",
      onclick: null,
      dataset: {},
      attrs,
      setAttribute(k: string, v: string) {
        attrs[k] = v;
      },
    };
  };

  const sandbox: Record<string, unknown> = {
    document: { createElement: () => makeEl() },
  };
  sandbox.window = sandbox;
  const src = fs.readFileSync(
    path.join(publicDir, "projectsPanel.js"),
    "utf-8",
  );
  vm.runInNewContext(src, sandbox, { filename: "projectsPanel.js" });

  const panel = (
    sandbox.KervanProjectsPanel as {
      create: (deps: Record<string, unknown>) => {
        render: (p: Project[]) => void;
      };
    }
  ).create({
    listEl,
    esc: (s: unknown) =>
      String(s ?? "")
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;"),
    getActiveTab: () => opts.activeTab ?? "__none__",
    getTab: () => ({ state: { sessionId: opts.homeTab ? "home" : "abc" } }),
    openHome: () => {
      homes += 1;
    },
    openProject: (p: Project) => {
      opened.push(p);
    },
  });

  return { panel, rows, opened, homesLeft: () => homes };
}

/** Every selector that addresses the unopenable row, by any of its three markers. */
const ROW_SELECTOR = /is-unopenable|proj-unopenable|\[aria-disabled/i;

const rowFor = (rows: Row[], cwd: string) =>
  rows.find((r) => r.dataset.cwd === cwd);

describe("projectsPanel: a row is a promise a tab can be opened (#788)", () => {
  test("a live project is a row that opens it", () => {
    const { panel, rows, opened } = loadPanel();
    panel.render([
      { id: "a", cwd: "/live/a", description: "Alpha", exists: true },
    ]);
    const row = rowFor(rows, "/live/a");
    assert.ok(row, "the row exists");
    assert.equal(row.className.includes("is-unopenable"), false);
    assert.match(row.innerHTML, /Alpha/);
    assert.ok(row.onclick, "and it is a control");
    row.onclick?.();
    assert.deepEqual(
      opened.map((p) => p.cwd),
      ["/live/a"],
    );
  });

  test("a project whose directory is gone is labelled and does not open", () => {
    const { panel, rows, opened } = loadPanel();
    panel.render([
      { id: "b", cwd: "/tmp/gone", description: "Gone", exists: false },
    ]);
    const row = rowFor(rows, "/tmp/gone");
    assert.ok(row);
    assert.match(row.className, /is-unopenable/);
    assert.equal(row.attrs["aria-disabled"], "true");
    // The reason, in text: colour alone is not a label, and the operator needs to
    // recognise which entry to remove.
    assert.match(row.innerHTML, /not openable/);
    assert.match(row.title, /\/tmp\/gone/);
    assert.equal(row.onclick, null, "there is no handler to fire");
    assert.deepEqual(opened, [], "and no tab can be created from it");
  });

  test("a daemon that does not report `exists` is treated as openable", () => {
    // Version skew: an older daemon (or a cached app.js) sends no field. Not told
    // is not the same as gone, and the pre-#788 behaviour is the honest reading.
    const { panel, rows } = loadPanel();
    panel.render([{ id: "c", cwd: "/live/c" }]);
    const row = rowFor(rows, "/live/c");
    assert.ok(row);
    assert.equal(row.className.includes("is-unopenable"), false);
    assert.ok(row.onclick);
  });

  test("the pinned home row appears once, even when the registry has it", () => {
    const { panel, rows } = loadPanel();
    panel.render([
      { id: "home", cwd: "/home/me", description: "Home", exists: true },
      { id: "d", cwd: "/live/d", description: "Delta", exists: true },
    ]);
    assert.equal(rows.filter((r) => r.dataset.cwd === "__home__").length, 1);
    assert.equal(rowFor(rows, "/home/me"), undefined, "no second home row");
    assert.equal(rows.length, 2);
  });

  test("the row on screen is marked active, and home knows when it is", () => {
    const onProject = loadPanel({ activeTab: "/live/e" });
    onProject.panel.render([{ id: "e", cwd: "/live/e", exists: true }]);
    assert.match(rowFor(onProject.rows, "/live/e")!.className, /active/);
    assert.doesNotMatch(
      rowFor(onProject.rows, "__home__")!.className,
      /active/,
    );

    const onHome = loadPanel({ activeTab: "__home__", homeTab: true });
    onHome.panel.render([{ id: "e", cwd: "/live/e", exists: true }]);
    assert.match(rowFor(onHome.rows, "__home__")!.className, /active/);
  });

  test("a project with no description is named by its id, not blank", () => {
    // The pre-#788 row rendered the description alone, so a project registered
    // without one was an unnamed row in the sidebar.
    const { panel, rows } = loadPanel();
    panel.render([{ id: "f1b2", cwd: "/live/f", exists: true }]);
    assert.match(rowFor(rows, "/live/f")!.innerHTML, /f1b2/);
  });

  test("the home row opens Home HQ and nothing else", () => {
    const { panel, rows, homesLeft, opened } = loadPanel();
    panel.render([]);
    rowFor(rows, "__home__")!.onclick?.();
    assert.equal(homesLeft(), 1);
    assert.deepEqual(opened, []);
  });

  /**
   * The badge must stay legible, and jsdom cannot compute a contrast ratio (#788).
   *
   * Four shapes were tried and three were measured failing. `opacity: .55` on the row
   * took the badge — then a child of `.proj-name` — to 2.60:1. Dimming by colour kept
   * the badge but only in the default theme (`--text-dim` is 6.03:1 there, 2.63:1 in
   * catppuccin-latte). Fading the label with `opacity` instead took `.proj-path` from
   * 6.03:1 to 2.79:1 and 1.63:1. So the row is not dimmed at all, and the state is
   * carried by the badge, `aria-disabled`, the tooltip and the absent click.
   *
   * Two things are therefore asserted where they live: the badge is not inside the
   * label (so a future fade cannot composite it), and no rule anywhere declares a
   * fade for this row — in any section, in any theme, and whether it fades with
   * `opacity` or with `filter: opacity()`.
   */
  test("nothing in an unopenable row is faded, and the badge sits outside the label", () => {
    const { panel, rows } = loadPanel();
    panel.render([
      { id: "g", cwd: "/tmp/gone2", description: "Gone", exists: false },
    ]);
    const html = rowFor(rows, "/tmp/gone2")!.innerHTML;

    assert.match(
      html,
      /class="proj-name">[^<]*<\/div><span class="proj-unopenable"/,
      "the badge follows the name box",
    );
    assert.doesNotMatch(
      html,
      /class="proj-name">[^<]*<span class="proj-unopenable"/,
      "inside .proj-name, any fade of the name would composite the badge too",
    );

    const css = fs.readFileSync(
      new URL("../public/style.css", import.meta.url),
      "utf8",
    );
    // Every rule, at every nesting depth. A flat `([^{}]+)\{([^}]*)\}` regex cannot
    // do this: `[data-theme="x"] { .row { opacity: .5 } }` is one pseudo-rule whose
    // selector is the theme, so a nested fade is invisible to it — which is exactly
    // the shape a per-theme override takes.
    const rules = cssRules(css);
    assert.ok(rules.length > 200, "the parser still sees the sheet");

    // The row is addressed three ways in the DOM — the class on the container, the
    // badge inside it, and `aria-disabled` on the container — and a guard that only
    // knows one of them is a guard the other two walk past. (Round 10 proved that:
    // `opacity: .55` on `.project-item .proj-unopenable` and on
    // `.project-item[aria-disabled="true"] .proj-name` both passed it.)
    const rowRules = rules.filter((r) => ROW_SELECTOR.test(r.selector));
    assert.ok(
      rowRules.length >= 3,
      "the row's own rules are still in style.css: the cursor, the hover, the badge",
    );

    const faded = rowRules
      .filter((r) =>
        /(?:^|[;{\s])opacity\s*:|filter\s*:[^;}]*opacity\s*\(/i.test(r.body),
      )
      .map((r) => r.selector);
    assert.deepEqual(
      faded,
      [],
      "no rule may fade the row, its label or its badge — not with `opacity`, not with `filter`, not in a theme block",
    );

    // Nor a replacement colour: `--text-dim` is 6.03:1 in the default theme and
    // 2.63:1 in catppuccin-latte, so a colour dim only dims where it is legible.
    const recoloured = rowRules
      .filter((r) => /\.proj-(name|path)/.test(r.selector))
      .filter((r) => /(?:^|[;{\s])color\s*:/i.test(r.body))
      .map((r) => r.selector);
    assert.deepEqual(
      recoloured,
      [],
      "no replacement colour on the label either — it dims only the default theme",
    );

    // Nor a theme token redefined on the row: `--text: #4a4a4a` dims exactly as well
    // as `opacity` and says nothing a reader would recognise as a fade.
    const retokened = rowRules
      .filter((r) => /(?:^|[;{\s])--[a-z-]+\s*:/i.test(r.body))
      .map((r) => r.selector);
    assert.deepEqual(
      retokened,
      [],
      "no row-scoped custom property: redefining --text on this row is a dim by another name",
    );

    // The above are all "must not exist", which a deleted rule satisfies. Pin what
    // has to exist, or the whole feature can be removed and the suite stays green.
    assert.ok(
      rowRules.some((r) => /cursor\s*:\s*default/.test(r.body)),
      "an unopenable row is not a pointer target",
    );
    const hovers = rowRules.filter((r) => r.selector.includes(":hover"));
    assert.ok(hovers.length > 0, "the hover rule is what keeps the wash off");
    for (const rule of hovers) {
      assert.match(
        rule.selector,
        /:not\(\.active\)/,
        "an active-but-unopenable row keeps its accent tint, so the hover rule must exclude it",
      );
      assert.match(rule.body, /background\s*:\s*transparent/);
    }

    // The badge is the only cue left, so its legibility is a property of the sheet,
    // not a comment: `--text` on the surface with a `--red` boundary. Red *text* is
    // 4.46:1 on catppuccin-latte and 3.32:1 on nord.
    const badges = rules.filter((r) => r.selector.includes("proj-unopenable"));
    assert.equal(badges.length, 1, "the badge has exactly one rule");
    assert.match(
      badges[0].body,
      /(?:^|[;{\s])color\s*:\s*var\(--text\)/,
      "the badge reads in body text colour, not red text",
    );
    assert.match(
      badges[0].body,
      /border\s*:[^;}]*var\(--red\)/,
      "and keeps the red as a border, which needs 3:1 as a non-text boundary",
    );
  });
});

/**
 * Every `selector { body }` pair in a stylesheet, including nested ones.
 *
 * Comments are stripped first: the comment above the rule explains why there is no
 * `opacity`, and a scan that counts prose would fail on a doc edit and pass on a fade
 * hidden under one.
 */
function cssRules(source: string): { selector: string; body: string }[] {
  const css = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const out: { selector: string; body: string }[] = [];
  const walk = (text: string) => {
    let start = 0;
    let i = 0;
    while (i < text.length) {
      if (text[i] === "{") {
        let depth = 1;
        let j = i + 1;
        let quote = "";
        while (j < text.length && depth > 0) {
          const ch = text[j];
          // A brace inside a string is content, not structure: `content: "}"` in a
          // body would otherwise close it early and hide every declaration after it.
          if (quote) {
            if (ch === "\\") j += 1;
            else if (ch === quote) quote = "";
          } else if (ch === '"' || ch === "'") {
            quote = ch;
          } else if (ch === "{") {
            depth += 1;
          } else if (ch === "}") {
            depth -= 1;
          }
          j += 1;
        }
        const selector = text.slice(start, i).trim();
        const body = text.slice(i + 1, j - 1);
        if (selector) out.push({ selector, body });
        walk(body);
        i = j;
        start = j;
        continue;
      }
      i += 1;
    }
  };
  walk(css);
  return out;
}
