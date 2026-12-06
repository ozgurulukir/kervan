/**
 * Streaming sibling of the smartui text converter: degrades `smartui` fenced
 * JSON to readable plain text chunk-by-chunk (#889 review). The whole-message
 * path lives in `smartuiText.ts`; this module adds the hold-back state a
 * stream needs so raw JSON never prints mid-fence.
 */

import { replaceSmartuiFences } from "./smartuiText.js";

const OPEN_TOKEN = "```smartui";

/** Where an open fence (text starts at its opener) is closed, or -1 if not yet.
 * Mirrors the whole-message path's closer rule (`FENCE` in `smartuiText.ts`):
 * the closing backticks sit at line start with only whitespace after them on
 * the line. */
function fenceEnd(text: string): number {
  const nl = text.indexOf("\n");
  if (nl === -1) return -1; // opener line itself still incomplete
  let searchFrom = nl + 1;
  for (;;) {
    const close = text.indexOf("```", searchFrom);
    if (close === -1) return -1;
    const lineStart = text.lastIndexOf("\n", close - 1) + 1;
    if (!/^[ \t]*$/.test(text.slice(lineStart, close))) {
      searchFrom = close + 3; // inline backticks never close a fence
      continue;
    }
    let k = close + 3;
    while (k < text.length && (text[k] === " " || text[k] === "\t")) k += 1;
    if (k >= text.length) return k;
    if (text[k] === "\n") return k + 1;
    if (text[k] === "\r") return text[k + 1] === "\n" ? k + 2 : k + 1;
    searchFrom = close + 3;
  }
}

/**
 * Streaming sibling of `replaceSmartuiFences` for surfaces that must write
 * assistant text chunk-by-chunk (#889 review; keeps the #552 streaming
 * contract): everything outside a smartui fence is emitted immediately, an
 * open fence is held back so its raw JSON can never print mid-stream, and a
 * completed fence is emitted as one converted unit. `flush()` converts the
 * remainder — an unterminated fence becomes the fallback note, matching the
 * whole-message path. Emitted text still needs the surface's own sanitizer,
 * so pass it inside `emit`.
 */
export function createSmartuiStreamFilter(emit: (text: string) => void): {
  push: (chunk: string) => void;
  flush: () => void;
} {
  let pending = "";
  const emitConverted = (text: string) => {
    if (text) emit(replaceSmartuiFences(text));
  };
  return {
    push(chunk: string) {
      pending += chunk;
      for (;;) {
        const opener = pending.indexOf(OPEN_TOKEN);
        if (opener === -1) {
          // Hold back a trailing PARTIAL opener, or the backticks of
          // "```smart" would print and the rest convert after it.
          let hold = 0;
          for (
            let len = Math.min(OPEN_TOKEN.length - 1, pending.length);
            len >= 1;
            len -= 1
          ) {
            if (pending.endsWith(OPEN_TOKEN.slice(0, len))) {
              hold = len;
              break;
            }
          }
          const cut = pending.length - hold;
          if (cut > 0) emit(pending.slice(0, cut));
          pending = pending.slice(cut);
          return;
        }
        if (opener > 0) {
          emit(pending.slice(0, opener));
          pending = pending.slice(opener);
        }
        const end = fenceEnd(pending);
        if (end === -1) return; // fence still open: keep holding
        emitConverted(pending.slice(0, end));
        pending = pending.slice(end);
      }
    },
    flush() {
      emitConverted(pending);
      pending = "";
    },
  };
}
