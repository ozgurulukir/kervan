/**
 * Client-side download + clipboard copy (#1238, #316; ported from
 * `smartui.js`). The bytes never leave the page: Blob → object URL →
 * synthetic `<a download>` click → revoke on the next tick (revoking in
 * the same task as the click cancels the download on some browsers).
 * Markdown copies to the clipboard, falling back to a `.md` download
 * when the Clipboard API is unavailable (plain-http gateway, old
 * browser). DOM/clipboard seams are injectable so node tests drive
 * fakes instead of a browser.
 */

export interface DownloadDeps {
  createObjectURL?: (blob: Blob) => string;
  revokeObjectURL?: (url: string) => void;
  makeAnchor?: () => {
    href: string;
    download: string;
    rel: string;
    style: { display: string };
    click(): void;
    parentNode: { removeChild(node: unknown): void } | null;
  };
  appendChild?: (node: unknown) => void;
  scheduleRevoke?: (fn: () => void) => void;
}

export interface ClipboardLike {
  writeText(text: string): Promise<void> | void;
}

/** Download `text` as a file via Blob + synthetic anchor click. */
export function downloadText(
  filename: string,
  mime: string,
  text: unknown,
  deps: DownloadDeps = {},
): void {
  const blob = new Blob([String(text == null ? "" : text)], {
    type: mime || "text/plain;charset=utf-8",
  });
  const createObjectURL =
    deps.createObjectURL ?? ((b: Blob) => URL.createObjectURL(b));
  const revokeObjectURL =
    deps.revokeObjectURL ?? ((u: string) => URL.revokeObjectURL(u));
  const url = createObjectURL(blob);
  const anchor =
    deps.makeAnchor?.() ??
    (document.createElement("a") as unknown as ReturnType<
      NonNullable<DownloadDeps["makeAnchor"]>
    >);
  anchor.href = url;
  anchor.download = String(filename || "kervan-export.txt");
  anchor.rel = "noopener";
  anchor.style.display = "none";
  const appendChild =
    deps.appendChild ?? ((n: unknown) => document.body.appendChild(n as Node));
  appendChild(anchor);
  anchor.click();
  if (anchor.parentNode) anchor.parentNode.removeChild(anchor);
  const schedule =
    deps.scheduleRevoke ?? ((fn: () => void) => setTimeout(fn, 0));
  schedule(() => revokeObjectURL(url));
}

/**
 * Copy to the clipboard, falling back when the API is unavailable.
 * Returns the text on success, `null` when the fallback ran; both
 * outcomes are best-effort, never a thrown error. A thenable clipboard
 * yields a promise of the same contract.
 */
export function copyText(
  text: unknown,
  fallback?: () => void,
  clipboard?: ClipboardLike | null,
): string | null | Promise<string | null> {
  const s = String(text == null ? "" : text);
  const clip: ClipboardLike | null =
    clipboard !== undefined
      ? clipboard
      : typeof navigator === "undefined"
        ? null
        : (navigator.clipboard ?? null);
  const useFallback = (): null => {
    if (typeof fallback === "function") fallback();
    return null;
  };
  if (!clip || typeof clip.writeText !== "function") return useFallback();
  try {
    const p = clip.writeText(s);
    if (p && typeof (p as Promise<void>).then === "function") {
      return (p as Promise<void>).then(
        () => s,
        () => useFallback(),
      );
    }
    return s;
  } catch {
    return useFallback();
  }
}
