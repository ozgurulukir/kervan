/**
 * Small browser actions shared by the panels (#1239): clipboard
 * copy with a guarded `navigator.clipboard` (absent outside secure
 * contexts / in tests) and SVG download for the graph panel.
 */

/** Copy text; callbacks fire on settle. No-op without a clipboard. */
export function copyText(
  text: string,
  onDone: () => void,
  onFail: () => void = () => {},
): void {
  const clipboard = (globalThis as unknown as { navigator?: Navigator })
    .navigator?.clipboard;
  if (!clipboard || !text) return;
  void clipboard.writeText(text).then(onDone, onFail);
}

/** Serialize the first `<svg>` under `root` and download it as `filename`. */
export function downloadSvg(
  root: HTMLElement | undefined,
  filename: string,
): void {
  const svgEl = root?.querySelector("svg");
  if (!svgEl) return;
  const source = new XMLSerializer().serializeToString(svgEl);
  const blob = new Blob([source], { type: "image/svg+xml;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = filename;
  document.body.appendChild(anchor);
  anchor.click();
  anchor.remove();
  URL.revokeObjectURL(url);
}

/** Filesystem-safe download base name (legacy graph export rule). */
export function svgFileBase(urn: string, fallback: string): string {
  return urn ? urn.replace(/[^a-zA-Z0-9_-]/g, "_") : fallback;
}
