/**
 * Interactive CLI splash: the Kervan mark plus the brand wordmark.
 *
 * The mark mirrors `assets/logo.svg` / `gateways/web/public/favicon.svg` (a
 * "K" built from a stem and two diagonals) so terminal and web agree on the
 * brand. The wordmark is derived from `BRAND_NAME` (ADR #228) so a rename is
 * a one-file edit, and `splash.test.ts` pins both the presence of the current
 * name and the absence of the pre-rebrand name and mascot.
 */
import { BOLD, FG_GRAY, FG_ORANGE, RESET } from "./colors.js";
import { BRAND_NAME } from "./brand.js";

/** Brand mark: a "K" made of solid blocks (stem + two diagonals). */
const MARK = ["██   ▄█▀", "██ ▄█▀  ", "████▀   ", "██ ▀█▄  ", "██   ▀█▄"];

/** Taglines rendered beside the mark, top-aligned under the wordmark. */
const TAGLINES = ["AI Coding Assistant", "Powered by Rust"];

/** `kervan` -> `K e r v a n`: capitalised, letter-spaced wordmark. */
export function renderWordmark(name: string = BRAND_NAME): string {
  const capitalised = name.charAt(0).toUpperCase() + name.slice(1);
  return [...capitalised].join(" ");
}

/** Full splash as one string, colours already applied. */
export function renderSplash(): string {
  const lines: string[] = [""];
  for (let i = 0; i < MARK.length; i++) {
    const accent =
      i === 0
        ? `${BOLD}${FG_ORANGE}${renderWordmark()}`
        : TAGLINES[i - 1]
          ? `${FG_GRAY}${TAGLINES[i - 1]}`
          : "";
    const right = accent ? `   ${accent}${RESET}` : "";
    lines.push(`  ${FG_ORANGE}${MARK[i]}${RESET}${right}`);
  }
  lines.push("");
  return lines.join("\n") + "\n";
}

/** Writes the splash to stdout. */
export function printSplash(): void {
  process.stdout.write(renderSplash());
}
