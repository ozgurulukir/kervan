// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { SmartUIContext } from "../smartui";
import { MarkdownBody } from "./components/MarkdownBody";
import { splitSmartuiSegments } from "./smartuiSegments";

describe("splitSmartuiSegments", () => {
  it("returns plain markdown when no smartui fence exists", () => {
    const out = splitSmartuiSegments("Hello\n\n```json\n{}\n```");
    expect(out).toEqual([
      { kind: "markdown", text: "Hello\n\n```json\n{}\n```" },
    ]);
  });

  it("extracts valid smartui fences between markdown sections", () => {
    const input = [
      "Before text",
      "",
      "```smartui",
      '{"type":"card","title":"Summary","children":[{"type":"text","text":"ok"}]}',
      "```",
      "",
      "After text",
    ].join("\n");
    const out = splitSmartuiSegments(input);
    expect(out).toHaveLength(3);
    expect(out[0]?.kind).toBe("markdown");
    expect(out[1]?.kind).toBe("smartui");
    expect(out[2]?.kind).toBe("markdown");
    if (out[1]?.kind === "smartui") {
      expect(out[1].spec).toEqual({
        type: "card",
        title: "Summary",
        children: [{ type: "text", text: "ok" }],
      });
    }
  });

  it("keeps malformed or primitive smartui fences as markdown", () => {
    const malformed = "```smartui\n{ not json }\n```";
    expect(splitSmartuiSegments(malformed)).toEqual([
      { kind: "markdown", text: malformed },
    ]);
    const primitive = "```smartui\n42\n```";
    expect(splitSmartuiSegments(primitive)).toEqual([
      { kind: "markdown", text: primitive },
    ]);
  });

  it("supports info suffixes and keeps unclosed fences as markdown", () => {
    const withSuffix = '```smartui status\n{"type":"text","text":"ready"}\n```';
    const out = splitSmartuiSegments(withSuffix);
    expect(out).toHaveLength(1);
    expect(out[0]?.kind).toBe("smartui");

    const unclosed = '```smartui\n{"type":"text","text":"partial"}';
    expect(splitSmartuiSegments(unclosed)).toEqual([
      { kind: "markdown", text: unclosed },
    ]);
  });
});

describe("MarkdownBody SmartUI integration", () => {
  it("renders smartui fences as SmartUI components and forwards action prompts", () => {
    const onActionPrompt = vi.fn();
    const spec = {
      type: "card",
      title: "Commit Summary",
      children: [
        { type: "metrics", items: [{ label: "Total", value: "2034" }] },
        {
          type: "actions",
          items: [{ label: "Refresh", prompt: "/status" }],
        },
      ],
    };
    const text = "Stats:\n\n```smartui\n" + JSON.stringify(spec) + "\n```";
    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(
      () =>
        createComponent(SmartUIContext.Provider, {
          value: { onActionPrompt },
          get children() {
            return createComponent(MarkdownBody, { text });
          },
        }),
      host,
    );

    try {
      expect(host.querySelector(".sui-card-title")?.textContent).toBe(
        "Commit Summary",
      );
      expect(host.querySelector(".sui-metric-value")?.textContent).toBe("2034");
      const btn = host.querySelector(
        "button.sui-btn",
      ) as HTMLButtonElement | null;
      expect(btn?.textContent).toBe("Refresh");
      btn?.click();
      expect(onActionPrompt).toHaveBeenCalledWith("/status");
    } finally {
      dispose();
      host.remove();
    }
  });

  it("skips SmartUI mounting while streaming", () => {
    const text = '```smartui\n{"type":"card","title":"Live"}\n```';
    const host = document.createElement("div");
    const dispose = render(
      () => createComponent(MarkdownBody, { text, streaming: true }),
      host,
    );
    try {
      expect(host.querySelector(".sui-card")).toBeNull();
      expect(host.querySelector("pre code")).not.toBeNull();
    } finally {
      dispose();
    }
  });
});
