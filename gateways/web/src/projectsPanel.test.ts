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
   * Three shapes were tried and two were measured failing. `opacity: .55` on the row
   * as a whole took the badge — a child of `.proj-name` — to 2.55:1. Dimming by
   * colour instead kept the badge but only in the default theme, where `--text-dim`
   * is 6.03:1; the light theme's `#8c8fa1` is 2.63:1 before any dim. Moving the badge
   * out and fading the label with `opacity` then took `.proj-path` from 6.03:1 to
   * 2.79:1 and 1.63:1. So the row is not dimmed at all, and the state is carried by
   * the badge's text, `aria-disabled` and the absent click.
   *
   * Two things are therefore asserted where they live: the badge is not inside the
   * label (so a future fade cannot composite it), and no rule in the row's own block
   * declares `opacity` or a replacement `color` for the label.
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
    // Bounded by the next section banner rather than that banner's exact wording,
    // so renaming a heading cannot silently widen the region to the whole file.
    const start = css.indexOf(".project-item {");
    const rest = css.slice(css.indexOf("\n", start));
    const end = rest.search(/^\/\* ── .* ── \*\/$/m);
    assert.ok(
      start > 0 && end > 0,
      "the .project-item block is still in style.css",
    );
    const region = rest.slice(0, end);
    assert.ok(
      region.includes("is-unopenable"),
      "and still rules the unopenable row",
    );

    // Comments carry `opacity` in prose (the block above explains why it is absent),
    // so they are stripped before the selectors are collected — otherwise a doc edit
    // fails the test and a real fade hidden next to a comment could pass.
    const rules = [
      ...region
        .replace(/\/\*[\s\S]*?\*\//g, "")
        .matchAll(/([^{}]+)\{([^}]*)\}/g),
    ];
    const faded = rules
      .filter(([, , body]) => /\bopacity\s*:/.test(body))
      .flatMap(([, selectors]) => selectors.split(",").map((s2) => s2.trim()));
    assert.deepEqual(
      faded,
      [],
      "no fade: there is none that clears AA in every theme (see the CSS comment)",
    );
    assert.doesNotMatch(
      region,
      /\.is-unopenable \.proj-name\b[^{]*\{[^}]*color\s*:/,
      "nor a replacement colour on the label, which dims only the default theme",
    );

    // ...and the same question asked of the whole file, because a rule for this row
    // appended in a later section — or inside a `[data-theme=...]` block — is outside
    // the region above and would dim exactly as well. The row's state must not be
    // expressed as a fade anywhere, in any theme.
    const anywhere = [
      ...css.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^}]*)\}/g),
    ]
      .filter(([, selectors]) => selectors.includes("is-unopenable"))
      .filter(([, , body]) => /\bopacity\s*:/.test(body))
      .map(([, selectors]) => selectors.trim());
    assert.deepEqual(
      anywhere,
      [],
      "no rule anywhere may fade the unopenable row — including one added later or per-theme",
    );
  });
});
