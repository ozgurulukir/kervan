import { describe, expect, it, vi } from "vitest";
import {
  lazyMermaid,
  renderDiagramSvg,
  sanitizeDiagramSvg,
  type MermaidLike,
  type SvgSanitizer,
} from "./svgSanitize";

const identitySanitizer: SvgSanitizer = {
  sanitize: (svg) => svg.replace(/<script.*?<\/script>/g, ""),
};

describe("sanitizeDiagramSvg", () => {
  it("passes svg through the injected sanitizer with svg profiles", () => {
    const seen: Array<Record<string, unknown> | undefined> = [];
    const sanitizer: SvgSanitizer = {
      sanitize: (svg, options) => {
        seen.push(options);
        return svg;
      },
    };
    expect(sanitizeDiagramSvg("<svg/>", sanitizer)).toBe("<svg/>");
    expect(seen[0]).toMatchObject({
      USE_PROFILES: { svg: true, svgFilters: true },
      ADD_ATTR: ["xmlns", "xmlns:xlink"],
    });
  });

  it("fails closed to empty string without a sanitizer", () => {
    // Node test env has no DOMPurify global.
    expect(sanitizeDiagramSvg("<svg onload=alert(1)>")).toBe("");
    expect(sanitizeDiagramSvg("<svg/>", null)).toBe("");
  });

  it("fails closed when the sanitizer throws", () => {
    const boom: SvgSanitizer = {
      sanitize: () => {
        throw new Error("boom");
      },
    };
    expect(sanitizeDiagramSvg("<svg/>", boom)).toBe("");
  });
});

describe("lazyMermaid", () => {
  it("loads once and memoizes the renderer", async () => {
    const render = vi.fn(async () => ({ svg: "<svg/>" }));
    const loader = vi.fn(async (): Promise<MermaidLike> => ({ render }));
    const lazy = lazyMermaid(loader);
    const first = await lazy();
    const second = await lazy();
    expect(loader).toHaveBeenCalledTimes(1);
    expect(second).toBe(first);
  });

  it("retries after a failed load instead of caching the rejection", async () => {
    let attempts = 0;
    const lazy = lazyMermaid(async (): Promise<MermaidLike> => {
      attempts++;
      if (attempts === 1) throw new Error("network");
      return { render: async () => ({ svg: "<svg/>" }) };
    });
    await expect(lazy()).rejects.toThrow("network");
    await expect(lazy()).resolves.toBeDefined();
    expect(attempts).toBe(2);
  });
});

describe("renderDiagramSvg", () => {
  it("loads mermaid lazily on first render and sanitizes the svg", async () => {
    const loadMermaid = vi.fn(async (): Promise<MermaidLike> => ({
      render: async () => ({
        svg: "<svg><script>alert(1)</script><text>x</text></svg>",
      }),
    }));
    const svg = await renderDiagramSvg(
      "graph TD",
      loadMermaid,
      identitySanitizer,
    );
    expect(loadMermaid).toHaveBeenCalledTimes(1);
    expect(svg).toContain("<text>x</text>");
    expect(svg).not.toContain("<script>");
  });

  it("returns empty when the sanitizer is unavailable (fail closed)", async () => {
    const loadMermaid = async (): Promise<MermaidLike> => ({
      render: async () => ({ svg: "<svg/>" }),
    });
    await expect(renderDiagramSvg("graph TD", loadMermaid, null)).resolves.toBe(
      "",
    );
  });

  it("propagates mermaid render failures", async () => {
    const loadMermaid = async (): Promise<MermaidLike> => ({
      render: async () => {
        throw new Error("parse error");
      },
    });
    await expect(
      renderDiagramSvg("bad", loadMermaid, identitySanitizer),
    ).rejects.toThrow("parse error");
  });
});
