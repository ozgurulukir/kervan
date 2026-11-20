/**
 * Interactive CLI splash: the Kervan mark plus the brand wordmark.
 *
 * The mark is an ASCII evocation of the K glyph in `assets/logo.svg` and
 * `gateways/web/public/favicon.svg` (stem, two diagonals, base bar) so the
 * terminal and the web surfaces agree on the brand.
 *
 * The wordmark is derived from `BRAND_NAME` (ADR #228) rather than inlined, so
 * no rendering site hardcodes the product name. A rename is `brand.ts` plus the
 * deliberate literal pins in `splash.test.ts` (the same trick `brand.rs` uses
 * for the Rust constants), never a sweep over every call site.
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
 * `kervan` -> `K e r v a n`: capitalised, letter-spaced wordmark.
 *
 * Each word is capitalised, letters are separated by one space and words by
 * three, so a multi-word name keeps its word boundaries
 * (`my brand` -> `M y   B r a n d`) instead of running together into an
 * unreadable block of letters.
 */
export function renderWordmark(name: string = BRAND_NAME): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  return words
    .map((word) =>
      [...(word.charAt(0).toUpperCase() + word.slice(1))].join(" "),
    )
    .join("   ");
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
