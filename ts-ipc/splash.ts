/**
 * Interactive CLI splash: the Kervan mark plus the brand wordmark.
 *
 * The mark is an ASCII evocation of the K glyph in `assets/logo.svg` and
 * `gateways/web/public/favicon.svg` (stem, two diagonals, base bar) so the
 * terminal and the web surfaces agree on the brand.
 *
 * The wordmark is derived from `BRAND_NAME` (ADR #228) rather than inlined, so
 * consumers never hardcode the product name. `splash.test.ts` pins the literal
 * wordmark as a deliberate brand assertion (the same thing `brand.rs` does for
 * the Rust constants), so a rename touches `brand.ts` plus that single pin —
 * not every rendering site.
 */
import { BOLD, FG_GRAY, FG_ORANGE, RESET } from "./colors.js";
import { BRAND_NAME } from "./brand.js";

/**
 * Brand mark: a "K" made of solid blocks — stem, two diagonals and the base
 * bar that the logo/favicon carry. Exported so the test can pin the artwork
 * itself, not just the text beside it.
 */
export const SPLASH_MARK = [
  "██   ▄█▀",
  "██ ▄█▀  ",
  "████▀   ",
  "██ ▀█▄  ",
  "██   ▀█▄",
  "▀▀▀▀▀▀▀▀",
];

/** Taglines rendered beside the mark, top-aligned under the wordmark. */
const TAGLINES = ["AI Coding Assistant", "Powered by Rust"];

/**
 * `kervan` -> `K e r v a n`: capitalised, letter-spaced wordmark. Internal
 * whitespace is collapsed so multi-word names stay single-spaced instead of
 * producing accidental double separators.
 */
export function renderWordmark(name: string = BRAND_NAME): string {
  const squashed = name.replace(/\s+/g, "");
  const capitalised = squashed.charAt(0).toUpperCase() + squashed.slice(1);
  return [...capitalised].join(" ");
}

/** Full splash as one string, colours already applied. */
export function renderSplash(name: string = BRAND_NAME): string {
  const lines: string[] = [""];
  for (let i = 0; i < SPLASH_MARK.length; i++) {
    const tagline = i === 1 ? TAGLINES[0] : i === 2 ? TAGLINES[1] : undefined;
    const accent =
      i === 0
        ? `${BOLD}${FG_ORANGE}${renderWordmark(name)}`
        : tagline
          ? `${FG_GRAY}${tagline}`
          : "";
    const right = accent ? `   ${accent}${RESET}` : "";
    lines.push(`  ${FG_ORANGE}${SPLASH_MARK[i]}${RESET}${right}`);
  }
  lines.push("");
  return lines.join("\n") + "\n";
}

/** Writes the splash to stdout. */
export function printSplash(): void {
  process.stdout.write(renderSplash());
}
