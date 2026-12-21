/**
 * Vendored third-party bundles served from the same origin.
 *
 * The hashes stay in `ui/public/vendor/MANIFEST.json` (the single
 * source of truth, copied to `dist/vendor/` by Vite) and are pinned by
 * `vendor.test.ts`. The loader only ever
 * injects same-origin script URLs so the kervan-web CSP `script-src 'self'`
 * remains intact (no CDN, no inline scripts).
 */

export type CriticalVendorName = "marked" | "highlight" | "dompurify";
export type LazyVendorName = "mermaid" | "html2pdf";
export type VendorName = CriticalVendorName | LazyVendorName;

export interface VendorAsset {
  file: string;
  global: string;
  lazy: boolean;
}

export const VENDOR_ASSETS: Readonly<Record<VendorName, VendorAsset>> = {
  marked: { file: "marked.min.js", global: "marked", lazy: false },
  highlight: { file: "highlight.min.js", global: "hljs", lazy: false },
  dompurify: { file: "purify.min.js", global: "DOMPurify", lazy: false },
  mermaid: { file: "mermaid.min.js", global: "mermaid", lazy: true },
  html2pdf: {
    file: "html2pdf.bundle.min.js",
    global: "html2pdf",
    lazy: true,
  },
};

export const CRITICAL_VENDOR: readonly CriticalVendorName[] = [
  "marked",
  "highlight",
  "dompurify",
];

export const LAZY_VENDOR: readonly LazyVendorName[] = ["mermaid", "html2pdf"];

export const VENDOR_STYLES = {
  highlightLight: "hljs-github.min.css",
  highlightDark: "hljs-github-dark.min.css",
} as const;

export const DEFAULT_VENDOR_BASE = "/vendor/";

/** True only for same-origin relative/path URLs allowed by `script-src 'self'`. */
export function isSelfCspUrl(url: string): boolean {
  if (!url || url.startsWith("//")) return false;
  return !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(url);
}

export function resolveVendorUrl(baseUrl: string, file: string): string {
  const base = baseUrl.endsWith("/") ? baseUrl : `${baseUrl}/`;
  const url = `${base}${file}`;
  if (!isSelfCspUrl(url)) {
    throw new Error(
      `Cannot load vendor asset from ${url} because the CSP only allows same-origin scripts. To fix, serve vendored bundles from a relative path such as ${DEFAULT_VENDOR_BASE}.`,
    );
  }
  return url;
}
