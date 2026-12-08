/**
 * Regression tests for Web UI hardening in #898:
 * - `SmartUI.flatToTree` / `renderSpec` handle cycles, deep trees, node budgets,
 *   and null trees without infinite recursion or uncaught TypeErrors.
 * - Malformed `projectsList` RPC payloads preserve the existing sidebar list
 *   instead of wiping rendered project rows.
 */
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { ALPHA, bootPage } from "./bootPage.test-helper.js";

describe("web UI hardening (#898)", () => {
  test("SmartUI.flatToTree and renderSpec safely break cycles and null trees", () => {
    const page = bootPage({ autoTail: false });
    try {
      const smartUi = page.window.eval("window.SmartUI") as {
        flatToTree: (spec: unknown) => {
          type?: string;
          children?: unknown[];
        } | null;
        renderSpec: (spec: unknown) => HTMLElement;
      };

      assert.equal(smartUi.flatToTree(null), null);
      const nullEl = smartUi.renderSpec(null);
      assert.ok(nullEl.textContent?.includes("invalid smartui spec"));

      const cyclicSpec = {
        root: "a",
        elements: {
          a: { type: "Box", props: {}, children: ["b"] },
          b: { type: "Box", props: {}, children: ["a"] },
        },
      };
      const tree = smartUi.flatToTree(cyclicSpec);
      assert.ok(tree && tree.type === "box");
      const rendered = smartUi.renderSpec(cyclicSpec);
      assert.ok(rendered instanceof page.window.HTMLElement);
    } finally {
      page.close();
    }
  });

  test("SmartUI.flatToTree caps deep trees and excessive node budgets", () => {
    const page = bootPage({ autoTail: false });
    try {
      const smartUi = page.window.eval("window.SmartUI") as {
        flatToTree: (spec: unknown) => Record<string, unknown> | null;
      };

      const deepElements: Record<string, unknown> = {};
      for (let i = 0; i < 65; i++) {
        deepElements[`n${i}`] = {
          type: "Box",
          props: {},
          children: i < 64 ? [`n${i + 1}`] : [],
        };
      }
      const deepTree = smartUi.flatToTree({
        root: "n0",
        elements: deepElements,
      });
      let depth = 0;
      let cursor: unknown = deepTree;
      while (cursor && typeof cursor === "object" && "children" in cursor) {
        depth++;
        const children = (cursor as { children?: unknown[] }).children;
        cursor = children && children.length > 0 ? children[0] : null;
      }
      assert.ok(depth <= 52, `expected depth <= 52, got ${depth}`);

      const wideChildren: string[] = [];
      const wideElements: Record<string, unknown> = {
        root: { type: "Box", props: {}, children: wideChildren },
      };
      for (let i = 0; i < 1200; i++) {
        const id = `c${i}`;
        wideChildren.push(id);
        wideElements[id] = { type: "Text", props: { text: id }, children: [] };
      }
      const wideTree = smartUi.flatToTree({
        root: "root",
        elements: wideElements,
      }) as { children?: unknown[] };
      assert.ok(
        (wideTree.children?.length ?? 0) <= 1000,
        "expected wide fanout capped at node budget <= 1000",
      );
    } finally {
      page.close();
    }
  });

  test("malformed projectsList payload preserves rendered sidebar rows", () => {
    const page = bootPage({ autoTail: false });
    try {
      page.deliver(ALPHA, {
        type: "rpcResult",
        method: "projectsList",
        data: {
          projects: [
            {
              id: "alpha",
              cwd: "/projects/alpha",
              description: "alpha",
              trust_scope: "full",
            },
          ],
        },
      });
      const countBefore = page.window.eval(
        "document.querySelectorAll(\"#project-list .project-item[data-cwd='/projects/alpha']\").length",
      ) as number;
      assert.equal(countBefore, 1);

      // Malformed payload: `projects` missing / non-array.
      page.deliver(ALPHA, {
        type: "rpcResult",
        method: "projectsList",
        data: { projects: "corrupted" },
      });
      const countAfter = page.window.eval(
        "document.querySelectorAll(\"#project-list .project-item[data-cwd='/projects/alpha']\").length",
      ) as number;
      assert.equal(
        countAfter,
        1,
        "sidebar project rows must not be wiped on malformed projectsList payload",
      );

      // #946: `projects: [null]` is an array, so the old guard let it reach
      // `projectsPanel.render`, which cleared the sidebar and threw on `p.id`.
      page.deliver(ALPHA, {
        type: "rpcResult",
        method: "projectsList",
        data: { projects: [null] },
      });
      assert.deepEqual(page.errors, [], "a null project row must not throw");

      page.deliver(ALPHA, {
        type: "rpcResult",
        method: "projectsList",
        data: {
          projects: [
            null,
            {
              id: "alpha",
              cwd: "/projects/alpha",
              description: "alpha",
              trust_scope: "full",
            },
          ],
        },
      });
      const countFiltered = page.window.eval(
        "document.querySelectorAll(\"#project-list .project-item[data-cwd='/projects/alpha']\").length",
      ) as number;
      assert.equal(
        countFiltered,
        1,
        "valid rows survive alongside malformed ones",
      );
      assert.deepEqual(page.errors, [], "malformed rows must not throw");
    } finally {
      page.close();
    }
  });
});
