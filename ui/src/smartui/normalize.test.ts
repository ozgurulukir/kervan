import { describe, expect, it } from "vitest";
import { flatToTree, isFlatSpec, specRootNodes } from "./normalize";

describe("flatToTree", () => {
  it("builds the nested tree, lowercasing types and spreading props", () => {
    const tree = flatToTree({
      root: "r",
      elements: {
        r: { type: "Card", props: { title: "Hi" }, children: ["h", "t"] },
        h: { type: "HEADING", props: { text: "Title", level: 2 } },
        t: { type: "text", props: { text: "Body" } },
      },
    });
    expect(tree).toEqual({
      type: "card",
      title: "Hi",
      children: [
        { type: "heading", text: "Title", level: 2 },
        { type: "text", text: "Body" },
      ],
    });
  });

  it("cuts cycles instead of looping", () => {
    const tree = flatToTree({
      root: "a",
      elements: {
        a: { type: "card", children: ["b"] },
        b: { type: "card", children: ["a"] },
      },
    });
    expect(tree?.type).toBe("card");
    const child = (tree?.children as unknown[])[0] as { children?: unknown[] };
    expect(child.children ?? []).toEqual([]);
  });

  it("drops unknown child ids and tolerates missing elements", () => {
    const tree = flatToTree({
      root: "r",
      elements: { r: { type: "card", children: ["ghost"] } },
    });
    expect(tree?.children).toEqual([]);
    expect(flatToTree({ root: "nope", elements: {} })).toBeNull();
    expect(flatToTree({ elements: {} })).toBeNull();
    expect(flatToTree(null)).toBeNull();
  });

  it("bounds depth so a long chain truncates", () => {
    const elements: Record<string, unknown> = {};
    for (let i = 0; i < 80; i++) {
      elements["n" + i] = { type: "card", children: ["n" + (i + 1)] };
    }
    elements.n80 = { type: "text", props: { text: "end" } };
    const tree = flatToTree({ root: "n0", elements });
    let depth = 0;
    let cur: unknown = tree;
    while (cur && typeof cur === "object") {
      depth++;
      const children = (cur as { children?: unknown[] }).children;
      cur = Array.isArray(children) ? children[0] : null;
    }
    expect(depth).toBeLessThanOrEqual(52);
  });
});

describe("specRootNodes", () => {
  it("renders a typed node as itself", () => {
    const node = { type: "card", title: "T" };
    expect(specRootNodes(node)).toEqual([node]);
  });

  it("renders each entry of a bare children list", () => {
    const a = { type: "text", text: "a" };
    const b = { type: "text", text: "b" };
    expect(specRootNodes({ children: [a, b] })).toEqual([a, b]);
  });

  it("renders each entry of a top-level array, dropping non-objects", () => {
    const a = { type: "text", text: "a" };
    expect(specRootNodes([a, 42, null])).toEqual([a]);
  });

  it("normalizes a flat spec to its tree", () => {
    const nodes = specRootNodes({
      root: "r",
      elements: { r: { type: "text", props: { text: "hi" } } },
    });
    expect(nodes).toEqual([{ type: "text", text: "hi" }]);
  });

  it("rejects unusable specs", () => {
    expect(specRootNodes(null)).toBeNull();
    expect(specRootNodes(42)).toBeNull();
    expect(specRootNodes("x")).toBeNull();
  });
});

describe("isFlatSpec", () => {
  it("detects the flat shape", () => {
    expect(isFlatSpec({ root: "r", elements: {} })).toBe(true);
    expect(isFlatSpec({ type: "card" })).toBe(false);
    expect(isFlatSpec(null)).toBe(false);
  });
});
