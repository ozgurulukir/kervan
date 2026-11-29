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
});

/**
 * The badge must stay legible, and jsdom cannot compute a contrast ratio (#788).
 *
 * The first attempt at this dimmed the whole row with `opacity`, which composites
 * the entire subtree — including the `<span class="proj-unopenable">` that lives
 * inside `.proj-name` — and took the one string that explains the row to ~2.6:1.
 * No DOM assertion could see that, so the invariant is pinned where it lives:
 * the dim must be a `color` on the name/path, and nothing may add `opacity`.
 */
test("the unopenable row dims by colour, never by opacity", () => {
  const css = fs.readFileSync(
    new URL("../public/style.css", import.meta.url),
    "utf8",
  );
  const rules = css.slice(
    css.indexOf(".project-item.is-unopenable"),
    css.indexOf("/* ── Search ── */"),
  );
  assert.ok(rules.length > 0, "the is-unopenable rules are still in style.css");
  assert.doesNotMatch(
    rules,
    /opacity/,
    "opacity composites the badge too — dim the name and path with a colour",
  );
  assert.match(rules, /\.proj-name\s*\{\s*color:/);
  assert.match(rules, /\.proj-path\s*\{\s*color:/);
  // And the badge keeps its own colour, which is what survives the inherited dim.
  assert.match(rules, /\.proj-unopenable\s*\{[^}]*color: var\(--red\)/);
});
