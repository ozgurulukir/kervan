import { describe, expect, it } from "vitest";
import {
  escapeMermaidId,
  escapeMermaidLabel,
  exactTextMatch,
  nodeIdMatches,
  shortLabel,
} from "./mermaidEscape";

describe("escapeMermaidId", () => {
  it("keeps alphanumerics and underscores, prefixes leading digits", () => {
    expect(escapeMermaidId("agent_1")).toBe("agent_1");
    expect(escapeMermaidId("9lives")).toBe("n_9lives");
    expect(escapeMermaidId("a-b.c:d")).toBe("a_b_c_d");
    expect(escapeMermaidId("")).toBe("node");
    expect(escapeMermaidId(undefined)).toBe("node");
  });

  it("hashes non-ASCII and punctuation-only ids stably", () => {
    const hashed = escapeMermaidId("caf\u00E9");
    expect(hashed).toMatch(/^n_[0-9a-z]+$/);
    expect(escapeMermaidId("caf\u00E9")).toBe(hashed);
    expect(escapeMermaidId("---")).toMatch(/^n_[0-9a-z]+$/);
    expect(escapeMermaidId("---")).not.toBe(escapeMermaidId("..."));
  });
});

describe("escapeMermaidLabel", () => {
  it("neutralizes quotes, brackets, pipes, and newlines", () => {
    expect(escapeMermaidLabel('a"b<c>d|e\nf')).toBe(
      "a#quot;b&lt;c&gt;d#124;e<br/>f",
    );
    expect(escapeMermaidLabel("")).toBe("");
    expect(escapeMermaidLabel(undefined)).toBe("");
  });
});

describe("shortLabel", () => {
  it("takes the last URN segment", () => {
    expect(shortLabel("urn:kervan:artifact:42")).toBe("42");
    expect(shortLabel("plain-id")).toBe("plain-id");
    expect(shortLabel("")).toBe("");
  });
});

describe("nodeIdMatches", () => {
  it("matches whole tokens, never prefixes (agent_1 vs agent_10)", () => {
    expect(nodeIdMatches("agent_1", "agent_1")).toBe(true);
    expect(nodeIdMatches("render-agent_1-2", "agent_1")).toBe(true);
    expect(nodeIdMatches("render-agent_10-2", "agent_1")).toBe(false);
    expect(nodeIdMatches("render-agent_1-2", "agent_10")).toBe(false);
    expect(nodeIdMatches("agent_12", "agent_1")).toBe(false);
  });
});

describe("exactTextMatch", () => {
  it("compares trimmed text against any candidate", () => {
    expect(exactTextMatch("  hello ", "hello", "bye")).toBe(true);
    expect(exactTextMatch("hello", null, undefined)).toBe(false);
    expect(exactTextMatch("", "")).toBe(true);
  });
});
