/**
 * The actions the projects sidebar gained around the shared store (#868, #869).
 *
 * Every mutation goes through `submitPrompt` (the slash bridge), by **id**, and
 * a row that cannot be removed says why before the click. The dead-row cleanup
 * is derived from `exists === false`, not from a stored hidden flag.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { loadPanel, rowFor } from "./projectsPanelHarness.test-helper.js";

const removeButton = (row: { children: Array<{ className: string }> }) =>
  row.children.find((child) => child.className === "project-remove") as any;

describe("projectsPanel lifecycle actions (#868, #869)", () => {
  test("a row shows the trust scope that gates creation", () => {
    const { panel, rows } = loadPanel();
    panel.render([
      { id: "a", cwd: "/a", exists: true, trust_scope: "full" },
      { id: "b", cwd: "/b", exists: true, trust_scope: "none" },
    ]);
    assert.match(rowFor(rows, "/a")!.innerHTML, /Full/);
    assert.match(rowFor(rows, "/b")!.innerHTML, /no trust/);
    assert.match(rowFor(rows, "/b")!.innerHTML, /is-untrusted/);
  });

  test("a shadow-mode gate says so instead of calling the row untrusted (#887)", () => {
    const { panel, rows } = loadPanel();
    panel.render([
      { id: "a", cwd: "/a", exists: true, trust_scope: "off" },
      { id: "b", cwd: "/b", exists: true, trust_scope: "none" },
    ]);
    const off = rowFor(rows, "/a")!.innerHTML;
    assert.match(off, /gate off/);
    assert.doesNotMatch(off, /no trust/);
    assert.doesNotMatch(
      off,
      /is-untrusted/,
      "a shadow-mode gate refuses nothing, so nothing is red",
    );
    // The enforcing reading is unchanged: no entry then really is a refusal.
    assert.match(rowFor(rows, "/b")!.innerHTML, /no trust/);
    assert.match(rowFor(rows, "/b")!.innerHTML, /is-untrusted/);
  });

  test("remove submits the slash bridge with the id, never the index", () => {
    const { panel, rows, submitted } = loadPanel();
    panel.render([{ id: "abcd1234", cwd: "/a", exists: true }]);
    const button = removeButton(rowFor(rows, "/a")!);
    assert.ok(button, "the row has a remove control");
    button.onclick({ stopPropagation() {} });
    assert.deepEqual(submitted, ["/projects remove abcd1234"]);
  });

  test("a project with an active team-run cannot be removed from the panel", () => {
    const { panel, rows, submitted } = loadPanel();
    panel.render([
      {
        id: "busy",
        cwd: "/busy",
        exists: true,
        active_teams: [{ id: "team-1" }],
      },
    ]);
    const button = removeButton(rowFor(rows, "/busy")!);
    assert.equal(button.disabled, true);
    assert.match(button.title, /active team run/);
    button.onclick({ stopPropagation() {} });
    assert.deepEqual(submitted, []);
  });

  test("a declined confirmation sends nothing", () => {
    const { panel, rows, submitted } = loadPanel({ confirm: false });
    panel.render([{ id: "a", cwd: "/a", exists: true }]);
    removeButton(rowFor(rows, "/a")!).onclick({ stopPropagation() {} });
    assert.deepEqual(submitted, []);
  });

  test("dead rows collapse behind one summary and prune is one command", () => {
    const { panel, rows, submitted } = loadPanel();
    panel.render([
      { id: "live", cwd: "/live", exists: true },
      { id: "gone1", cwd: "/gone1", exists: false },
      { id: "gone2", cwd: "/gone2", exists: false },
    ]);
    const summary = rows.find((r) =>
      r.className.includes("project-dead-summary"),
    )!;
    assert.ok(summary, "a summary row is rendered");
    assert.match(summary.innerHTML, /2 not openable/);
    assert.match(rowFor(rows, "/gone1")!.className, /is-collapsed/);

    const prune = summary.children.find(
      (child) => child.className === "project-prune",
    ) as any;
    prune.onclick({ stopPropagation() {} });
    assert.deepEqual(submitted, ["/projects prune"]);
  });

  test("the new-workspace form submits trust then create in one command", () => {
    const { panel, newWorkspaceEl, submitted } = loadPanel({
      withNewWorkspace: true,
    });
    panel.render([]);
    const [path, description, scope, button] = newWorkspaceEl!
      .children as any[];
    path.value = "/tmp/new-ws";
    description.value = "demo";
    scope.value = "full";
    button.onclick();
    assert.deepEqual(submitted, [
      "/projects new /tmp/new-ws demo --trust --scope full",
    ]);
    assert.equal(path.value, "", "the accepted form resets");
    assert.equal(description.value, "");
  });
});
