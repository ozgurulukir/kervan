import { describe, expect, it, vi } from "vitest";
import {
  CRITICAL_VENDOR,
  LAZY_VENDOR,
  VENDOR_ASSETS,
  isSelfCspUrl,
  resolveVendorUrl,
} from "./assets";
import {
  bootVendorBundles,
  createVendorLoader,
  type ScriptElementLike,
  type VendorDocumentLike,
} from "./loader";

class FakeScript implements ScriptElementLike {
  src = "";
  async = false;
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
}

class FakeDocument implements VendorDocumentLike {
  readonly scripts: FakeScript[] = [];
  readonly head = {
    appendChild: (node: ScriptElementLike) => {
      this.scripts.push(node as FakeScript);
      return node;
    },
  };

  createElement(_tag: "script"): ScriptElementLike {
    return new FakeScript();
  }
}

describe("CSP self-origin guard", () => {
  it("accepts same-origin paths and rejects schemes or protocol-relative URLs", () => {
    expect(isSelfCspUrl("/vendor/marked.min.js")).toBe(true);
    expect(isSelfCspUrl("./vendor/marked.min.js")).toBe(true);
    expect(isSelfCspUrl("vendor/marked.min.js")).toBe(true);
    for (const url of [
      "https://cdn.example/marked.min.js",
      "http://cdn.example/marked.min.js",
      "//cdn.example/marked.min.js",
      "data:text/javascript,alert(1)",
      "javascript:alert(1)",
      "",
    ]) {
      expect(isSelfCspUrl(url)).toBe(false);
    }
  });

  it("resolves assets under the configured base and refuses a CDN base", () => {
    expect(resolveVendorUrl("/vendor", "marked.min.js")).toBe(
      "/vendor/marked.min.js",
    );
    expect(() =>
      resolveVendorUrl("https://cdn.example/vendor", "marked.min.js"),
    ).toThrow(/same-origin/);
  });
});

describe("vendor asset manifest coverage", () => {
  it("splits every known asset into critical or lazy groups", () => {
    expect([...CRITICAL_VENDOR, ...LAZY_VENDOR].sort()).toEqual(
      Object.keys(VENDOR_ASSETS).sort(),
    );
    expect(CRITICAL_VENDOR).toEqual(["marked", "highlight", "dompurify"]);
    expect(LAZY_VENDOR).toEqual(["mermaid", "html2pdf"]);
  });
});

describe("createVendorLoader", () => {
  it("loads critical bundles with same-origin script tags", async () => {
    const doc = new FakeDocument();
    const loader = createVendorLoader({ document: doc, globals: {} });
    const pending = loader.loadCritical();
    expect(doc.scripts.map((script) => script.src)).toEqual([
      "/vendor/marked.min.js",
      "/vendor/highlight.min.js",
      "/vendor/purify.min.js",
    ]);
    for (const script of doc.scripts) {
      expect(script.async).toBe(true);
      script.onload?.();
    }
    await pending;
  });

  it("lazy-loads mermaid, dedupes in-flight loads, and pins strict security", async () => {
    const doc = new FakeDocument();
    const globals: Record<string, unknown> = {};
    const initialize = vi.fn();
    const onMermaidReady = vi.fn();
    const loader = createVendorLoader({
      document: doc,
      globals,
      onMermaidReady,
    });

    const first = loader.loadLazy("mermaid");
    const second = loader.loadLazy("mermaid");
    expect(second).toBe(first);
    expect(doc.scripts.map((script) => script.src)).toEqual([
      "/vendor/mermaid.min.js",
    ]);
    globals.mermaid = { initialize };
    doc.scripts[0]?.onload?.();
    await first;
    expect(initialize).toHaveBeenCalledWith({
      startOnLoad: false,
      theme: "default",
      securityLevel: "strict",
    });
    expect(onMermaidReady).toHaveBeenCalledTimes(1);

    const pdf = loader.loadLazy("html2pdf");
    expect(doc.scripts.map((script) => script.src)).toEqual([
      "/vendor/mermaid.min.js",
      "/vendor/html2pdf.bundle.min.js",
    ]);
    doc.scripts[1]?.onload?.();
    await pdf;
  });

  it("skips injection when the vendor global is already present", async () => {
    const doc = new FakeDocument();
    const loader = createVendorLoader({
      document: doc,
      globals: { marked: { parse: vi.fn() } },
    });
    await loader.load("marked");
    expect(doc.scripts).toHaveLength(0);
  });

  it("drops a failed load so a later retry gets a fresh attempt", async () => {
    const doc = new FakeDocument();
    const loader = createVendorLoader({ document: doc, globals: {} });
    const failed = loader.load("html2pdf");
    doc.scripts[0]?.onerror?.();
    await expect(failed).rejects.toThrow(/Cannot load vendor bundle/);

    const retried = loader.load("html2pdf");
    expect(doc.scripts).toHaveLength(2);
    doc.scripts[1]?.onload?.();
    await retried;
  });

  it("rejects a CDN base URL without creating a script tag", async () => {
    const doc = new FakeDocument();
    const loader = createVendorLoader({
      document: doc,
      baseUrl: "https://cdn.example/vendor/",
      globals: {},
    });
    await expect(loader.load("marked")).rejects.toThrow(/same-origin/);
    expect(doc.scripts).toHaveLength(0);
  });

  it("boots critical bundles with same-origin scripts and tolerates a failed load", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      const doc = new FakeDocument();
      const loader = createVendorLoader({ document: doc, globals: {} });
      const first = bootVendorBundles(loader);
      expect(doc.scripts.map((script) => script.src)).toEqual([
        "/vendor/marked.min.js",
        "/vendor/highlight.min.js",
        "/vendor/purify.min.js",
      ]);
      for (const script of doc.scripts) script.onerror?.();
      await expect(first).resolves.toBeUndefined();
      expect(warn).toHaveBeenCalledTimes(1);
      expect(warn).toHaveBeenCalledWith(
        expect.stringMatching(/Critical vendor bundle load failed/),
        expect.any(Error),
      );

      const second = bootVendorBundles(loader);
      for (const script of doc.scripts.slice(3)) script.onload?.();
      await expect(second).resolves.toBeUndefined();
      expect(warn).toHaveBeenCalledTimes(1);
    } finally {
      warn.mockRestore();
    }
  });
});
