// @vitest-environment jsdom
/**
 * Production-default wiring regression (#1432): mounts the graph
 * controller with the real `vendorMermaidLoader` and no injected fake
 * sanitizer or renderer. The only "fake" is the script element ->
 * global registration performed by the browser when a same-origin
 * vendored bundle loads.
 */
import DOMPurify from "dompurify";
import { afterEach, describe, expect, it } from "vitest";
import { createRoot } from "solid-js";
import {
  createVendorLoader,
  type ScriptElementLike,
  type VendorDocumentLike,
} from "../vendor/loader";
import { FakeTransport } from "./fakeTransport";
import { createGraphController } from "./graphController";
import { vendorMermaidLoader } from "./svgSanitize";

const HOSTILE_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script><text>ok</text></svg>';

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

/** Simulate the browser loading the two vendored bundles. */
function serveScripts(
  doc: FakeDocument,
  globals: Record<string, unknown>,
  failPurify = false,
): void {
  for (const script of [...doc.scripts]) {
    if (script.src === "/vendor/purify.min.js") {
      if (failPurify) {
        script.onerror?.();
      } else {
        globals.DOMPurify = DOMPurify;
        script.onload?.();
      }
    } else if (script.src === "/vendor/mermaid.min.js") {
      globals.mermaid = {
        render: async () => ({ svg: HOSTILE_SVG }),
      };
      script.onload?.();
    }
  }
}

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

afterEach(() => {
  delete (globalThis as Record<string, unknown>).DOMPurify;
  delete (globalThis as Record<string, unknown>).mermaid;
});

describe("production-default graph wiring", () => {
  it("renders a sanitized causal graph without an injected sanitizer", async () => {
    const doc = new FakeDocument();
    const globals = globalThis as Record<string, unknown>;
    const loader = createVendorLoader({ document: doc, globals });
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, vendorMermaidLoader(loader));
      graph.fetchCausal("urn:artifact:9");
      t.emit({
        type: "rpcResult",
        method: "catalogWhy",
        data: { target_urn: "urn:artifact:9", chain: [] },
      });
      serveScripts(doc, globals);
      await flush();
      expect(doc.scripts.map((s) => s.src)).toContain("/vendor/purify.min.js");
      expect(doc.scripts.map((s) => s.src)).toContain("/vendor/mermaid.min.js");
      expect(graph.errorText()).toBeNull();
      expect(graph.svgHtml()).toContain("<svg");
      expect(graph.svgHtml()).not.toContain("<script");
      graph.dispose();
      dispose();
    });
  });

  it("renders a sanitized team DAG without an injected sanitizer", async () => {
    const doc = new FakeDocument();
    const globals = globalThis as Record<string, unknown>;
    const loader = createVendorLoader({ document: doc, globals });
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, vendorMermaidLoader(loader));
      graph.switchMode("team");
      t.emit({
        type: "rpcResult",
        method: "teamList",
        data: {
          teams: [
            {
              status: "running",
              agents: [{ id: "a1", name: "One", dependencies: [] }],
            },
          ],
        },
      });
      serveScripts(doc, globals);
      await flush();
      expect(doc.scripts.map((s) => s.src)).toContain("/vendor/purify.min.js");
      expect(graph.errorText()).toBeNull();
      expect(graph.svgHtml()).toContain("<svg");
      expect(graph.svgHtml()).not.toContain("<script");
      graph.dispose();
      dispose();
    });
  });

  it("fails closed when the vendored sanitizer bundle cannot load", async () => {
    const doc = new FakeDocument();
    const globals = globalThis as Record<string, unknown>;
    const loader = createVendorLoader({ document: doc, globals });
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, vendorMermaidLoader(loader));
      graph.fetchCausal("urn:artifact:9");
      t.emit({
        type: "rpcResult",
        method: "catalogWhy",
        data: { target_urn: "urn:artifact:9", chain: [] },
      });
      serveScripts(doc, globals, true);
      await flush();
      expect(graph.svgHtml()).toBeNull();
      expect(graph.errorText()).toMatch(/Cannot load vendor bundle/);
      expect(globals.DOMPurify).toBeUndefined();
      graph.dispose();
      dispose();
    });
  });
});
