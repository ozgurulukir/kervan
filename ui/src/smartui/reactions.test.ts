import { describe, expect, it } from "vitest";
import {
  REACTION_NS,
  loadReactions,
  reactionKey,
  reactionState,
  reactionValue,
  saveReactions,
  toggleReaction,
} from "./reactions";
import type { StorageLike } from "./types";

function fakeStorage(initial: Record<string, string> = {}): StorageLike & {
  data: Record<string, string>;
} {
  const data = { ...initial };
  return {
    data,
    getItem: (k) => (k in data ? data[k] : null),
    setItem: (k, v) => {
      data[k] = v;
    },
  };
}

describe("reactionValue / reactionKey", () => {
  it("allowlist-gates values", () => {
    expect(reactionValue("up")).toBe("up");
    expect(reactionValue("down")).toBe("down");
    expect(reactionValue("bogus")).toBe("");
    expect(reactionValue(null)).toBe("");
    expect(reactionValue(42)).toBe("");
  });

  it("keys rows by merge identity; non-objects have no key", () => {
    expect(reactionKey(null)).toBe("");
    expect(reactionKey({ ts: "t", kind: "k", correlation_id: "c" })).toBe(
      "t\nk\nc",
    );
  });
});

describe("loadReactions", () => {
  it("reads and allowlist-filters the stored map", () => {
    const s = fakeStorage({
      [REACTION_NS]: JSON.stringify({ a: "up", b: "bogus", c: "down" }),
    });
    expect(loadReactions(s)).toEqual({ a: "up", c: "down" });
  });

  it("degrades corrupt/absent/throwing stores to {}", () => {
    expect(loadReactions(fakeStorage())).toEqual({});
    expect(loadReactions(fakeStorage({ [REACTION_NS]: "{nope" }))).toEqual({});
    expect(loadReactions(fakeStorage({ [REACTION_NS]: "[1,2]" }))).toEqual({});
    expect(loadReactions(null)).toEqual({});
    const throwing: StorageLike = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => undefined,
    };
    expect(loadReactions(throwing)).toEqual({});
  });
});

describe("toggleReaction", () => {
  it("sets, clears on second click, and replaces on the other value", () => {
    const m1 = toggleReaction({}, "k", "up");
    expect(m1).toEqual({ k: "up" });
    expect(toggleReaction(m1, "k", "up")).toEqual({});
    expect(toggleReaction(m1, "k", "down")).toEqual({ k: "down" });
  });

  it("ignores invalid values and empty keys without mutating input", () => {
    const input = { k: "up" };
    const out = toggleReaction(input, "k", "bogus");
    expect(out).toEqual({ k: "up" });
    expect(toggleReaction(input, "", "down")).toEqual({ k: "up" });
    expect(input).toEqual({ k: "up" });
    expect(out).not.toBe(input);
  });
});

describe("saveReactions / reactionState", () => {
  it("writes the allowlist-filtered map and reports store failures", () => {
    const s = fakeStorage();
    expect(saveReactions(s, REACTION_NS, { a: "up", b: "bogus" })).toBe(true);
    expect(JSON.parse(s.data[REACTION_NS])).toEqual({ a: "up" });
    expect(saveReactions(null, REACTION_NS, {})).toBe(false);
    const throwing: StorageLike = {
      getItem: () => null,
      setItem: () => {
        throw new Error("quota");
      },
    };
    expect(saveReactions(throwing, REACTION_NS, { a: "up" })).toBe(false);
  });

  it("pairs the allowlist with pressed state per row", () => {
    const state = reactionState({ k: "down" }, "k");
    expect(state.map((r) => [r.value, r.pressed])).toEqual([
      ["up", false],
      ["down", true],
    ]);
    expect(reactionState({}, "k").every((r) => !r.pressed)).toBe(true);
  });
});
