// @vitest-environment jsdom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { describe, expect, it } from "vitest";
import { SmartUI } from "./SmartUI";

describe("SmartUI list", () => {
  it("renders unordered items inside a ul element", () => {
    const host = document.createElement("div");
    const dispose = render(
      () =>
        createComponent(SmartUI, {
          spec: {
            type: "card",
            title: "Touched areas",
            children: [
              {
                type: "list",
                items: [
                  "kervan-web",
                  { text: "ui", detail: "12 commits" },
                  { text: "docs", href: "https://example.com" },
                ],
              },
            ],
          },
        }),
      host,
    );
    try {
      const ul = host.querySelector("ul.sui-list");
      expect(ul).not.toBeNull();
      expect(host.textContent).not.toContain("render error");
      const items = ul?.querySelectorAll("li") ?? [];
      expect(items).toHaveLength(3);
      expect(items[0]?.textContent).toBe("kervan-web");
      expect(items[1]?.textContent).toBe("ui — 12 commits");
      expect(items[2]?.querySelector("a")?.getAttribute("href")).toBe(
        "https://example.com",
      );
    } finally {
      dispose();
    }
  });

  it("renders ordered items inside an ol element", () => {
    const host = document.createElement("div");
    const dispose = render(
      () =>
        createComponent(SmartUI, {
          spec: {
            type: "list",
            ordered: true,
            items: ["first", "second"],
          },
        }),
      host,
    );
    try {
      const ol = host.querySelector("ol.sui-list");
      expect(ol).not.toBeNull();
      expect(ol?.querySelectorAll("li")).toHaveLength(2);
    } finally {
      dispose();
    }
  });
});
