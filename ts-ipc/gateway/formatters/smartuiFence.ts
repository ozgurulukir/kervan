/**
 * Linear-time scanner for `smartui` fenced blocks.
 *
 * Replaces regex fence matching so pathological inputs (many repeated tabs or
 * unclosed ` ```smartui ` openers) never trigger polynomial backtracking.
 */

const OPEN_TOKEN = "```smartui";

function isHorizontalSpace(text: string, from: number, to: number): boolean {
  for (let i = from; i < to; i += 1) {
    if (text[i] !== " " && text[i] !== "\t") return false;
  }
  return true;
}

/**
 * Replace every ```smartui fence in `text` using `convert(body)`.
 *
 * Matches the CommonMark-compatible opener/closer rules: the language token is
 * the first whitespace-delimited word of the info string, and a fence closes
 * only on a line containing optional horizontal whitespace followed by ` ``` `
 * and optional horizontal whitespace before `\r?\n` or EOF. An unclosed fence
 * replaces the rest of the message with `fallback`.
 */
export function scanSmartuiFences(
  text: string,
  convert: (body: string) => string,
  fallback: string,
): string {
  if (!text.includes(OPEN_TOKEN)) return text;
  let out = "";
  let cursor = 0;
  let searchFrom = 0;
  while (searchFrom < text.length) {
    const open = text.indexOf(OPEN_TOKEN, searchFrom);
    if (open === -1) break;
    const after = open + OPEN_TOKEN.length;
    const ch = text[after];
    if (ch !== " " && ch !== "\t" && ch !== "\n" && ch !== "\r") {
      searchFrom = after;
      continue;
    }
    const nl = text.indexOf("\n", after);
    if (nl === -1) {
      // No newline remains, so this opener line is the final line. When only
      // horizontal filler follows the token there is no info string to leak
      // and the text passes through (the manyTabs case); any other trailing
      // content is an incomplete opener whose info string must not print raw,
      // so it takes the unclosed-fence fallback (#1527).
      if (isHorizontalSpace(text, after, text.length)) break;
      return out + text.slice(cursor, open) + fallback;
    }
    if (ch === "\r" && nl !== after + 1) {
      searchFrom = after;
      continue;
    }
    const bodyStart = nl + 1;
    let closeFrom = bodyStart;
    let lineStart = bodyStart;
    let nextNl = text.indexOf("\n", bodyStart);
    let matched = false;
    while (closeFrom < text.length) {
      const close = text.indexOf("```", closeFrom);
      if (close === -1) break;
      while (nextNl !== -1 && nextNl < close) {
        lineStart = nextNl + 1;
        nextNl = text.indexOf("\n", lineStart);
      }
      let end = close + 3;
      while (end < text.length && (text[end] === " " || text[end] === "\t")) {
        end += 1;
      }
      const atLineEnd =
        end === text.length ||
        text[end] === "\n" ||
        (text[end] === "\r" && text[end + 1] === "\n");
      if (
        lineStart > bodyStart &&
        isHorizontalSpace(text, lineStart, close) &&
        atLineEnd
      ) {
        out +=
          text.slice(cursor, open) +
          convert(text.slice(bodyStart, lineStart - 1));
        cursor = end;
        searchFrom = end;
        matched = true;
        break;
      }
      closeFrom = close + 3;
    }
    if (!matched) {
      return out + text.slice(cursor, open) + fallback;
    }
  }
  return out + text.slice(cursor);
}
