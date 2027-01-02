import {
  CRITICAL_VENDOR,
  DEFAULT_VENDOR_BASE,
  LAZY_VENDOR,
  VENDOR_ASSETS,
  resolveVendorUrl,
  type LazyVendorName,
  type VendorName,
} from "./assets";

export interface ScriptElementLike {
  src: string;
  async: boolean;
  onload: (() => void) | null;
  onerror: (() => void) | null;
}

export interface VendorDocumentLike {
  createElement(tag: "script"): ScriptElementLike;
  head: { appendChild(node: ScriptElementLike): unknown };
}

export interface VendorLoaderOptions {
  document?: VendorDocumentLike;
  baseUrl?: string;
  globals?: Record<string, unknown>;
  mermaidTheme?: "dark" | "default";
  onMermaidReady?: () => void;
}

export interface VendorLoader {
  load(name: VendorName): Promise<void>;
  loadCritical(): Promise<void>;
  loadLazy(name: LazyVendorName): Promise<void>;
}

function browserDocument(): VendorDocumentLike | undefined {
  if (typeof document === "undefined") return undefined;
  return document as unknown as VendorDocumentLike;
}

/** Create a CSP-safe on-demand script loader bound to one document/scope. */
export function createVendorLoader(
  options: VendorLoaderOptions = {},
): VendorLoader {
  const baseUrl = options.baseUrl ?? DEFAULT_VENDOR_BASE;
  const globals =
    options.globals ?? (globalThis as unknown as Record<string, unknown>);
  const pending = new Map<VendorName, Promise<void>>();

  const isPresent = (name: VendorName) =>
    typeof globals[VENDOR_ASSETS[name].global] !== "undefined";

  const initMermaid = () => {
    const mermaid = globals.mermaid as
      | { initialize?: (settings: Record<string, unknown>) => void }
      | undefined;
    if (!mermaid || typeof mermaid.initialize !== "function") return;
    try {
      // securityLevel "strict" re-enables mermaid's sanitizer for
      // model-produced diagrams. Never relax it to "loose" (#468).
      mermaid.initialize({
        startOnLoad: false,
        theme: options.mermaidTheme ?? "default",
        securityLevel: "strict",
      });
      options.onMermaidReady?.();
    } catch {
      // A broken vendor bundle must not take the page down.
    }
  };

  const load = (name: VendorName): Promise<void> => {
    const asset = VENDOR_ASSETS[name];
    if (!asset) {
      return Promise.reject(
        new Error(
          `Cannot load unknown vendor bundle ${String(name)}. To fix, use one of ${Object.keys(VENDOR_ASSETS).join(", ")}.`,
        ),
      );
    }
    if (isPresent(name)) {
      if (name === "mermaid") initMermaid();
      return Promise.resolve();
    }
    const inFlight = pending.get(name);
    if (inFlight) return inFlight;

    const doc = options.document ?? browserDocument();
    if (!doc) {
      return Promise.reject(
        new Error(
          `Cannot load vendor bundle ${asset.file} because no document is available. To fix, run in a browser or inject a document.`,
        ),
      );
    }

    let src: string;
    try {
      src = resolveVendorUrl(baseUrl, asset.file);
    } catch (error) {
      return Promise.reject(error);
    }

    const promise = new Promise<void>((resolve, reject) => {
      const script = doc.createElement("script");
      script.src = src;
      script.async = true;
      script.onload = () => {
        pending.delete(name);
        if (name === "mermaid") initMermaid();
        resolve();
      };
      script.onerror = () => {
        // Drop the entry so a later retry gets a fresh attempt instead of a
        // cached rejection.
        pending.delete(name);
        reject(
          new Error(
            `Cannot load vendor bundle ${src}. To fix, verify the asset is served from the same origin and retry.`,
          ),
        );
      };
      doc.head.appendChild(script);
    });
    pending.set(name, promise);
    return promise;
  };

  return {
    load,
    loadCritical: () =>
      Promise.all(CRITICAL_VENDOR.map((name) => load(name))).then(
        () => undefined,
      ),
    loadLazy: (name) => {
      if (!LAZY_VENDOR.includes(name)) {
        return Promise.reject(
          new Error(
            `Cannot lazy-load ${name} because it is on the critical path. To fix, call loadCritical() or load().`,
          ),
        );
      }
      return load(name);
    },
  };
}

let appVendorLoader: VendorLoader | null = null;

/** One shared loader for the app's same-origin vendor bundles. */
export function defaultVendorLoader(): VendorLoader {
  return (appVendorLoader ??= createVendorLoader());
}

/**
 * Load critical vendor bundles (including the DOMPurify global required
 * by the diagram sanitizer) at boot. A failed bundle must not take down
 * the shell; consumers such as the graph path retry on demand.
 */
export function bootVendorBundles(
  loader: VendorLoader = defaultVendorLoader(),
): Promise<void> {
  return loader.loadCritical().catch((error: unknown) => {
    // The shell stays up; the graph path retries the failed bundle on demand.
    console.warn(
      "Critical vendor bundle load failed; retrying on demand.",
      error,
    );
  });
}
