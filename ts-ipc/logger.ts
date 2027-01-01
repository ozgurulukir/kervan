import * as fs from "fs";

const LEVELS = { DEBUG: 0, INFO: 1, WARN: 2, ERROR: 3 } as const;
type Level = keyof typeof LEVELS;

let currentLevel: number = LEVELS.INFO;
let logFilePath: string | null = null;
const MAX_LOG_BYTES = 5 * 1024 * 1024;
const MAX_ROTATED_LOGS = 3;

const REDACTION_MARKER = "[REDACTED]";

/**
 * The `key = value` rule, mirroring the Rust `KEYWORD_PATTERN`
 * (engine/security.rs). Quote-aware (#465): a JSON-quoted key (`"api_key":`)
 * matches via the optional surrounding quotes, and the value is the rest of
 * the non-whitespace run after the separator, terminating on a quote — so
 * base64 blobs, URL credentials and env-style assignments are not truncated
 * at the first `/` or `+`.
 */
const KEYWORD_RULE =
  /["']?(?:api[_-]?key|token|secret|password)["']?\s*[:=]\s*['"]?[^\s'"]+/iy;

/**
 * Credential shapes that stand without a keyword. The last two rules are
 * TS-only additions (#465): bare chat bot / app tokens that appear in
 * gateway diagnostics without any `token:` prefix. The Rust side stays
 * keyword-driven by design.
 */
const SHAPE_RULES: RegExp[] = [
  /Bearer\s+[^\s'"]+/gi,
  /sk-[A-Za-z0-9_-]{16,}/g,
  /ghp_[A-Za-z0-9]{36}/g,
  /github_pat_[A-Za-z0-9_]{22,}/g,
  /AKIA[0-9A-Z]{16}/g,
  /xox[baprs]-[A-Za-z0-9_-]{10,}/g,
  // URL with embedded basic-auth credentials; the host stays readable.
  /[a-z][a-z0-9+.-]*:\/\/[^\s:/@]+:[^\s/@]+/gi,
  // `Basic <base64>` credentials.
  /Basic\s+[A-Za-z0-9+/=_-]{8,}/gi,
  // PEM private-key header plus its base64 body lines (a bare header matches).
  /-----BEGIN(?: [A-Z0-9]+)* PRIVATE KEY-----(?:\s[A-Za-z0-9+/=]{16,})*/gi,
  // Chat bot tokens (Telegram-style `id:token`, also `bot<id>:<token>` in API URLs).
  /\b(?:bot)?\d{8,10}:[A-Za-z0-9_-]{30,}(?![A-Za-z0-9_-])/g,
  // Chat app tokens (three-segment base64).
  /\b[A-Za-z0-9_-]{24}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,}\b/g,
];

/**
 * Trim trailing sentence punctuation off a keyword match span, mirroring the
 * Rust `extend_keyword_span`: a value followed by prose
 * (`api_key=abc, then more`) swallows the punctuation, and a credential never
 * ends in sentence punctuation.
 */
const TRAILING_PUNCTUATION = new Set([
  ",",
  ".",
  ";",
  ":",
  "!",
  "?",
  ")",
  "]",
  "}",
]);

function extendKeywordSpan(text: string, end: number): number {
  let cursor = end;
  while (cursor > 0 && TRAILING_PUNCTUATION.has(text.charAt(cursor - 1))) {
    cursor--;
  }
  return cursor;
}

/**
 * Span-aware redaction (#465), mirroring the Rust `redact_secrets`: all rules
 * are matched against the SAME input, the keyword rule is scanned at every
 * letter offset (overlapping, so a pair nested inside another pair's value is
 * found — a plain non-overlapping `.replace` left the tail of a nested pair
 * unmasked in a single pass), and the union of the spans is masked.
 */
export function redactSensitiveText(message: string): string {
  const spans: Array<[number, number]> = [];
  for (let offset = 0; offset < message.length; offset++) {
    const ch = message.charAt(offset);
    const isAlpha = (ch >= "a" && ch <= "z") || (ch >= "A" && ch <= "Z");
    if (!isAlpha) continue;
    KEYWORD_RULE.lastIndex = offset;
    const found = KEYWORD_RULE.exec(message);
    if (found && found.index === offset) {
      spans.push([
        offset,
        extendKeywordSpan(message, offset + found[0].length),
      ]);
    }
  }
  for (const rule of SHAPE_RULES) {
    for (const found of message.matchAll(rule)) {
      spans.push([found.index ?? 0, (found.index ?? 0) + found[0].length]);
    }
  }
  if (spans.length === 0) return message;

  // Union of the spans: overlapping spans collapse into one marker; merely
  // touching spans stay separate so two neighbouring secrets keep two
  // markers (same semantics as the Rust side).
  spans.sort((a, b) => a[0] - b[0]);
  const merged: Array<[number, number]> = [];
  for (const [start, end] of spans) {
    const last = merged[merged.length - 1];
    if (last && start < last[1]) last[1] = Math.max(last[1], end);
    else merged.push([start, end]);
  }

  let out = "";
  let cursor = 0;
  for (const [start, end] of merged) {
    out += message.slice(cursor, start) + REDACTION_MARKER;
    cursor = end;
  }
  return out + message.slice(cursor);
}

function format(level: Level, component: string, msg: string): string {
  const entry = {
    ts: new Date().toISOString(),
    level,
    component,
    msg,
  };
  if (process.env.KERVAN_LOG_FORMAT === "json") return JSON.stringify(entry);
  return `[${entry.ts.replace("T", " ").slice(0, 23)}] [${level.padEnd(5)}] [${component}] ${msg}`;
}

function write(level: Level, component: string, msg: string): void {
  if (LEVELS[level] < currentLevel) return;
  const line = format(level, component, redactSensitiveText(msg));
  // Logs belong on stderr; stdout is reserved for program output so `--json`
  // consumers receive exactly one document (#553).
  console.error(line);
  if (logFilePath) {
    const lineBytes = Buffer.byteLength(line) + 1;
    const currentBytes = fs.existsSync(logFilePath)
      ? fs.statSync(logFilePath).size
      : 0;
    if (currentBytes + lineBytes > MAX_LOG_BYTES) {
      for (let index = MAX_ROTATED_LOGS - 1; index >= 1; index--) {
        const oldPath = `${logFilePath}.${index}`;
        const newPath = `${logFilePath}.${index + 1}`;
        if (fs.existsSync(oldPath)) fs.renameSync(oldPath, newPath);
      }
      if (fs.existsSync(logFilePath))
        fs.renameSync(logFilePath, `${logFilePath}.1`);
    }
    try {
      fs.appendFileSync(logFilePath, line + "\n", {
        encoding: "utf8",
        mode: 0o600,
      });
    } catch (error) {
      console.error(
        `Log write error: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }
}

export function createLogger(component: string) {
  return {
    debug: (msg: string) => write("DEBUG", component, msg),
    info: (msg: string) => write("INFO", component, msg),
    warn: (msg: string) => write("WARN", component, msg),
    error: (msg: string) => write("ERROR", component, msg),
  };
}

export const logger = createLogger("ts-ipc");

export function setLogLevel(level: Level): void {
  currentLevel = LEVELS[level];
}

export type CliLogLevel = "quiet" | "normal" | "verbose";
let currentCliLogLevel: CliLogLevel = "verbose";

export function getCliLogLevel(): CliLogLevel {
  return currentCliLogLevel;
}

export function setCliLogLevel(level: CliLogLevel): void {
  currentCliLogLevel = level;
}

export function setLogFile(filePath: string): void {
  logFilePath = filePath;
  try {
    if (fs.existsSync(filePath)) fs.chmodSync(filePath, 0o600);
  } catch (error) {
    console.error(
      `Log permission error: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}
