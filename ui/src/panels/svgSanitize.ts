/**
 * Diagram SVG sanitization + lazy mermaid loading (#1239, successor
 * of `sanitizeDiagramSvg` in `app.js` #468 and the `KV.load("mermaid")`
 * gate in `graphVisualizer.js`).
 *
 * Model/agent-produced diagram source reaches the DOM as rendered
 * SVG. Strict mermaid neutralizes HTML labels itself; this wrapper
 * is the guard immediately before every diagram sink, and it fails
 * closed: a string-regex scrub cannot be complete (an event handler
 * split across a chunk boundary is not tag-shaped), so when the
 * DOMPurify bundle is missing the result is `""` and the caller
 * keeps the diagram source visible instead of injecting unverified
 * SVG. Mermaid loads lazily on first render; the vendored DOMPurify
 * global is ensured by the same loader before sanitization.
 */
import { defaultVendorLoader, type VendorLoader } from "../vendor/loader";

export interface SvgSanitizer {
  sanitize(svg: string, options?: Record<string, unknown>): string;
}

export interface MermaidLike {
  render(id: string, code: string): Promise<{ svg: string }>;
}

export type MermaidLoader = () => Promise<MermaidLike>;

const SANITIZE_OPTIONS: Record<string, unknown> = {
  USE_PROFILES: { svg: true, svgFilters: true },
  ADD_ATTR: ["xmlns", "xmlns:xlink"],
};

function globalSanitizer(): SvgSanitizer | null {
  const candidate = (globalThis as unknown as Record<string, unknown>)
    .DOMPurify as SvgSanitizer | undefined;
  return candidate && typeof candidate.sanitize === "function"
    ? candidate
    : null;
}

/**
 * Sanitize rendered diagram SVG. `sanitizer` is injectable for
 * tests/hosts; the default reads the vendored `DOMPurify` global.
 * Returns `""` (fail closed) when no sanitizer is available.
 */
export function sanitizeDiagramSvg(
  svg: string,
  sanitizer?: SvgSanitizer | null,
): string {
  const active = sanitizer ?? globalSanitizer();
  if (!active) return "";
  try {
    return active.sanitize(String(svg ?? ""), SANITIZE_OPTIONS);
  } catch {
    return "";
  }
}

/**
 * Memoize a mermaid loader: the first successful load is cached for
 * the page lifetime; a failed load clears the cache so the next
 * diagram (or click) retries instead of reusing the rejection.
 */
export function lazyMermaid(loader: MermaidLoader): MermaidLoader {
  let pending: Promise<MermaidLike> | null = null;
  return () => {
    if (!pending) {
      pending = loader().catch((error: unknown) => {
        pending = null;
        throw error;
      });
    }
    return pending;
  };
}

/**
 * Default loader: vendored DOMPurify and mermaid via the shared CSP-safe
 * vendor loader. Both settle before rendering so the fail-closed global
 * sanitizer is present even when boot's critical load has not finished
 * (or failed) — no unsanitized SVG is ever injected.
 */
export function vendorMermaidLoader(
  loader: VendorLoader = defaultVendorLoader(),
  globals: Record<string, unknown> = globalThis as Record<string, unknown>,
): MermaidLoader {
  return lazyMermaid(async () => {
    await Promise.all([loader.load("dompurify"), loader.loadLazy("mermaid")]);
    const mermaid = globals.mermaid as MermaidLike | undefined;
    if (!mermaid || typeof mermaid.render !== "function") {
      throw new Error(
        "Cannot render diagram because the mermaid bundle did not register a renderer. To fix, verify the vendor asset is served and retry.",
      );
    }
    return mermaid;
  });
}

let renderSeq = 0;

/**
 * Render mermaid source to sanitized SVG. Loads mermaid lazily on
 * first call. Throws when mermaid fails to load/render; returns
 * `""` when the sanitizer is unavailable (fail closed — the caller
 * shows the source text instead).
 */
export async function renderDiagramSvg(
  code: string,
  loadMermaid: MermaidLoader,
  sanitizer?: SvgSanitizer | null,
): Promise<string> {
  const mermaid = await loadMermaid();
  const renderId =
    "mermaid-graph-" + ++renderSeq + "-" + Math.random().toString(36).slice(2);
  const { svg } = await mermaid.render(renderId, code);
  return sanitizeDiagramSvg(svg, sanitizer);
}
