import { describe, expect, it } from "vitest";
import { lookup, subst, substInline, substString } from "./subst";

const ctx = {
  live: { count: 3, items: ["a", "b"], nested: { deep: "x" } },
  name: "panel",
};

describe("lookup", () => {
  it("walks dotted paths and yields undefined on missing hops", () => {
    expect(lookup(ctx, "live.count")).toBe(3);
    expect(lookup(ctx, "live.nested.deep")).toBe("x");
    expect(lookup(ctx, "live.missing")).toBeUndefined();
    expect(lookup(ctx, "nope.deeper")).toBeUndefined();
    expect(lookup(null, "a.b")).toBeUndefined();
  });
});

describe("substString / substInline", () => {
  it("replaces {{ }} and {% %} with context values", () => {
    expect(substString("n={{live.count}}", ctx)).toBe("n=3");
    expect(substString("n={{ live.count }}", ctx)).toBe("n=3");
    expect(substInline("n={% live.count %}", ctx)).toBe("n=3");
  });

  it("renders unresolved lookups as an em-dash", () => {
    expect(substString("{{missing}}", ctx)).toBe("—");
    expect(substInline("{% missing %}", ctx)).toBe("—");
  });

  it("stringifies objects as JSON", () => {
    expect(substString("{{live.nested}}", ctx)).toBe('{"deep":"x"}');
  });
});

describe("subst", () => {
  it("applies both string forms", () => {
    expect(subst("{%name%}: {{live.count}}", ctx)).toBe("panel: 3");
  });

  it("resolves $ref against the context", () => {
    expect(subst({ $ref: "live.items" }, ctx)).toEqual(["a", "b"]);
    expect(subst({ $ref: "live.count" }, ctx)).toBe(3);
  });

  it("falls back by field kind for unresolved $ref", () => {
    expect(subst({ $ref: "rows" }, ctx)).toEqual([]);
    expect(subst({ $ref: "live.labels" }, ctx)).toEqual([]);
    expect(subst({ $ref: "live.value" }, ctx)).toBe("—");
    expect(subst({ $ref: "live.value", $default: "dflt" }, ctx)).toBe("dflt");
  });

  it("recurses objects and arrays without mutating the input", () => {
    const input = {
      type: "metrics",
      items: [{ label: "Events", value: "{{live.count}}" }],
    };
    const before = JSON.stringify(input);
    const out = subst(input, ctx) as typeof input;
    expect(out.items[0].value).toBe("3");
    expect(JSON.stringify(input)).toBe(before);
  });

  it("passes scalars through", () => {
    expect(subst(42, ctx)).toBe(42);
    expect(subst(true, ctx)).toBe(true);
    expect(subst(null, ctx)).toBeNull();
  });

  it("returns original references for untouched subtrees", () => {
    const untouched = { label: "Static", value: "plain" };
    const untouchedArr = [{ k: "a", v: "b" }];
    const input = {
      type: "card",
      items: [untouched, { label: "Live", value: "{{live.count}}" }],
      extra: untouchedArr,
    };
    const out = subst(input, ctx) as typeof input;
    expect(out).not.toBe(input);
    expect(out.items[0]).toBe(untouched);
    expect(out.items[1]).not.toBe(input.items[1]);
    expect(out.items[1].value).toBe("3");
    expect(out.extra).toBe(untouchedArr);

    const staticTree = {
      type: "card",
      items: [untouched],
      extra: untouchedArr,
    };
    expect(subst(staticTree, ctx)).toBe(staticTree);
  });
});
