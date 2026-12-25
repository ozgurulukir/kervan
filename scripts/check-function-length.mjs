#!/usr/bin/env node
// Function-length ratchet — policy: docs/policies/function-length.md
//
// Complements the file-length ratchet (scripts/check-file-length.mjs): a file
// can be under 300 lines while one function inside it is 900. This check uses
// a lightweight brace/indent extractor (no parser dependency) for Rust and
// TypeScript, pins every currently-over-limit function in
// scripts/function-length-allowlist.json, and fails when a NEW function crosses
// the threshold or a grandfathered one GROWS past its recorded count.
//
// Modes (exactly one per invocation):
//   (default)                          check the tree against the allowlist
//   --list                             print "<key>\t<lines>\t<file>:<line>"
//                                      for every over-limit function (baseline aid)
//   --update                           lower/remove only; never raise or add
//   --override <key> --reason "<why> (#NNN)"
//                                      record ONE deliberate exception at its
//                                      current measured length
//   --threshold <n>                    override the 300-line limit (or set
//                                      FUNCTION_MAX_LINES in the environment)
//
// Exit codes: 0 ok, 1 policy violation / malformed baseline, 2 usage error.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const DEFAULT_MAX_LINES = 300;
export const ALLOWLIST_REL_PATH = "scripts/function-length-allowlist.json";
export const ISSUE_REF = /#\d+/;
export const MIN_REASON_PROSE = 8;
const SCANNED_EXT = [".rs", ".ts", ".tsx"];

// ---------------------------------------------------------------------------
// Source masking — replace string/comment contents with spaces so braces in
// `println!("{x}")` or `json!({ ... })` do not corrupt the brace count.
// ---------------------------------------------------------------------------

/** @returns {string[]} one masked string per line, line breaks preserved */
export function maskSource(text, language) {
  const isRust = language === "rust";
  const masked = [];
  let line = "";
  let i = 0;
  // Previous code context, used to tell a regex literal (`/re/g`) from
  // division (`a / b`). Carried across lines so `=\n  /re/` still counts.
  let lastCode = null;
  let lastIdent = "";
  const push = (c) => {
    if (c === "\n") {
      masked.push(line);
      line = "";
    } else line += " ";
  };
  const markCode = (c) => {
    if (/[A-Za-z0-9_$]/.test(c)) lastIdent += c;
    else lastIdent = "";
    lastCode = c;
  };
  while (i < text.length) {
    const c = text[i];
    const next = text[i + 1];
    if (c === "\n") {
      masked.push(line);
      line = "";
      i++;
      continue;
    }
    if (c === "/" && next === "/") {
      while (i < text.length && text[i] !== "\n") push(text[i++]);
      continue;
    }
    if (c === "/" && next === "*") {
      push(text[i++]);
      push(text[i++]);
      while (i < text.length && !(text[i] === "*" && text[i + 1] === "/"))
        push(text[i++]);
      if (i < text.length) {
        push(text[i++]);
        push(text[i++]);
      }
      continue;
    }
    // TS/JS regex literal. Only when the preceding code context allows a
    // literal (`=`, `(`, `,`, `[`, operator, keyword …); `/` after an
    // identifier or `)` is division and stays code. Line-scoped: without a
    // closing `/` before the newline, treat it as division — an unterminated
    // literal must not swallow the rest of the file.
    if (!isRust && c === "/" && next !== "/" && next !== "*") {
      const kw =
        lastIdent === "return" ||
        lastIdent === "typeof" ||
        lastIdent === "case" ||
        lastIdent === "in" ||
        lastIdent === "of" ||
        lastIdent === "new" ||
        lastIdent === "delete" ||
        lastIdent === "void" ||
        lastIdent === "do" ||
        lastIdent === "else" ||
        lastIdent === "yield" ||
        lastIdent === "await" ||
        lastIdent === "instanceof";
      const op = lastCode !== null && "(=,:[!&|?{;}+-*%^~<>".includes(lastCode);
      const start = lastCode === null && lastIdent === "";
      if (kw || op || start) {
        let j2 = i + 1;
        let inClass = false;
        let closed = -1;
        while (j2 < text.length && text[j2] !== "\n") {
          if (text[j2] === "\\") {
            j2 += 2;
            continue;
          }
          if (text[j2] === "[") inClass = true;
          else if (text[j2] === "]") inClass = false;
          else if (text[j2] === "/" && !inClass) {
            closed = j2;
            break;
          }
          j2++;
        }
        if (closed !== -1) {
          for (; i <= closed; i++) push(text[i]);
          while (i < text.length && /[a-z]/i.test(text[i])) push(text[i++]);
          lastCode = "/";
          lastIdent = "";
          continue;
        }
      }
    }
    // Rust raw strings: r"...", r#"..."#, br##"..."##.
    const raw = isRust ? /^(?:b?r)(#+)?"/.exec(text.slice(i)) : null;
    if (raw) {
      const hashes = raw[1] ?? "";
      const close = `"${hashes}`;
      for (const ch of raw[0]) push(ch);
      i += raw[0].length;
      while (i < text.length && !text.startsWith(close, i)) push(text[i++]);
      for (let n = 0; n < close.length; n += 1) push(text[i++]);
      continue;
    }
    // Rust lifetimes ('a, '_ , 'static) are code, not char literals. A
    // char literal is a single character (or escape) between two quotes.
    if (
      isRust &&
      c === "'" &&
      /^'[A-Za-z_][A-Za-z0-9_]*[^']/.test(text.slice(i))
    ) {
      line += c;
      markCode(c);
      i++;
      continue;
    }
    if (c === '"' || c === "'" || (!isRust && c === "`")) {
      const quote = c;
      push(text[i++]);
      while (i < text.length) {
        if (text[i] === "\\" && i + 1 < text.length) {
          push(text[i++]);
          push(text[i++]);
          continue;
        }
        // An unterminated '…" string ends at the line break: JS/TS string
        // literals cannot span lines (a trailing `\` is handled above), and
        // letting one run on would blank the lines that follow.
        if (text[i] === "\n" && quote !== "`" && !isRust) break;
        push(text[i]);
        if (text[i++] === quote) break;
      }
      lastCode = quote;
      lastIdent = "";
      continue;
    }
    line += c;
    markCode(c);
    i++;
  }
  masked.push(line);
  return masked;
}

/** True when the `{` at `col` is the body of an arrow (`=> {`). */
function arrowBody(row, col) {
  let k = col - 1;
  // `=> ({` — a parenthesized object/sequence body still belongs to the arrow.
  while (k >= 0 && /[\s()]/.test(row[k])) k--;
  if (k < 0 || row[k] !== ">") return false;
  k--;
  while (k >= 0 && /\s/.test(row[k])) k--;
  return k >= 0 && row[k] === "=";
}

/** Line index of the closing brace of the body opened at (line, column). */
function bodyEnd(masked, startLine, startCol) {
  let depth = 0;
  for (let li = startLine; li < masked.length; li++) {
    const row = masked[li];
    for (let ci = li === startLine ? startCol : 0; ci < row.length; ci++) {
      if (row[ci] === "{") depth++;
      else if (row[ci] === "}" && --depth === 0) return li;
    }
  }
  return masked.length - 1; // unbalanced source: measure to EOF
}

const RUST_FN =
  /^\s*(?:(?:pub(?:\([^)]*\))?|async|unsafe|extern\s+"[^"]+"|const)\s+)*fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*[<(]/;
const TS_FN =
  /^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s*\*?\s*([A-Za-z_$][\w$]*)\s*\(/;
const TS_ARROW =
  /^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=[^;]*=>/;
// Params are matched with `.*\)` rather than `[^)]*` so methods whose
// parameters contain nested parens (`now: number = Date.now()`,
// `handle(cb: () => void)`) are not dropped. The line must still end in the
// declaration's `{`, which keeps statements (`return (foo);`) out.
const TS_METHOD =
  /^\s+(?:public\s+|private\s+|protected\s+|static\s+|async\s+|override\s+|readonly\s+)*([A-Za-z_$][\w$]*)\s*\(.*\)\s*(?::[^{;]+)?\{\s*$/;
// Object-literal property arrows (`execute: async (args) => { ... }`) and
// inline callbacks (`items.map((x) => { ... })`) are functions too. The latter
// have no name, so keyFunctions gives each one a stable <arrow>#N identity.
const TS_PROP_ARROW =
  /^\s+(?:async\s+)?([A-Za-z_$][\w$]*)\s*:\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][\w$]*)\s*(?::[^=]+)?=>\s*\{/;
const TS_ANON_ARROW = /=>\s*\{/;
const TS_KEYWORDS = new Set(["if", "for", "while", "switch", "catch", "with"]);

/**
 * Find candidate functions and their body lengths. Pure: no filesystem I/O.
 * @returns {{name: string, line: number, lines: number, file: string}[]}
 */
export function extractFunctions(text, filePath, language) {
  const original = text.split("\n");
  const masked = maskSource(text, language);
  const out = [];
  // Rust `mod tests { ... }` is test code, not production surface.
  const testRanges = [];
  if (language === "rust") {
    for (let i = 0; i < masked.length; i++) {
      if (/^\s*mod\s+tests\s*\{/.test(masked[i])) {
        testRanges.push([i, bodyEnd(masked, i, masked[i].indexOf("{"))]);
      }
    }
  }
  for (let i = 0; i < original.length; i++) {
    if (testRanges.some(([a, b]) => i >= a && i <= b)) continue;
    const row = original[i];
    let name = null;
    let arrowMatched = false;
    if (language === "rust") name = RUST_FN.exec(row)?.[1] ?? null;
    else if ((name = TS_FN.exec(row)?.[1] ?? null)) {
      // plain declaration — brace body measured below
    } else if ((name = TS_ARROW.exec(row)?.[1] ?? null)) arrowMatched = true;
    else if ((name = TS_METHOD.exec(row)?.[1] ?? null)) {
      // plain method — brace body measured below
    } else if ((name = TS_PROP_ARROW.exec(row)?.[1] ?? null))
      arrowMatched = true;
    else if (TS_ANON_ARROW.test(row)) {
      name = "<arrow>";
      arrowMatched = true;
    }
    if (!name || (language !== "rust" && TS_KEYWORDS.has(name))) continue;
    // Locate the body's opening brace: same line, or a few lines later for
    // wrapped signatures. Walk characters instead of taking the first `{` —
    // a destructure/default parameter (`function f({ a }) {`, `x = {}`) or a
    // type-literal/const-generic brace (`: { a: number } {`, `<N = { 1 }>`)
    // sits before the body and would otherwise close the count early.
    // A `;` outside parens/brackets first means a bodyless declaration
    // (trait method, abstract member); `[u8; 4]` params are bracketed, so
    // their `;` does not end the scan.
    let braceLine = -1;
    let braceCol = -1;
    let semiLine = -1;
    let paren = 0;
    let bracket = 0;
    let skip = 0;
    outer: for (let j = i; j < Math.min(i + 20, masked.length); j++) {
      const row = masked[j];
      for (let c = 0; c < row.length; c++) {
        const ch = row[c];
        if (skip > 0) {
          if (ch === "{") skip++;
          else if (ch === "}") skip--;
          else if (ch === "(") paren++;
          else if (ch === ")") paren--;
          else if (ch === "[") bracket++;
          else if (ch === "]") bracket--;
          continue;
        }
        if (ch === "(") paren++;
        else if (ch === ")") paren--;
        else if (ch === "[") bracket++;
        else if (ch === "]") bracket--;
        else if (ch === ";") {
          if (paren === 0 && bracket === 0) {
            semiLine = j;
            break outer;
          }
        } else if (ch === "{" && arrowBody(row, c)) {
          // `=> {` is always the body, even inside call parens
          // (`client.on("x", (p) => { … })`).
          braceLine = j;
          braceCol = c;
          break outer;
        } else if (ch === "{" && paren === 0 && bracket === 0) {
          let k = c - 1;
          while (k >= 0 && /\s/.test(row[k])) k--;
          const prev = k >= 0 ? row[k] : "";
          if (
            prev === ":" ||
            prev === "<" ||
            (prev === "=" && language === "rust")
          )
            skip = 1;
          else {
            braceLine = j;
            braceCol = c;
            break outer;
          }
        }
      }
    }
    if (braceLine === -1) {
      // Expression-bodied arrow (`const f = a => b;`, `=> ({ … })`): measure
      // declaration through the terminating `;` — there is no brace to count.
      if (arrowMatched && semiLine !== -1)
        out.push({
          name,
          line: i + 1,
          lines: semiLine - i + 1,
          file: filePath,
        });
      continue;
    }
    const end = bodyEnd(masked, braceLine, braceCol);
    out.push({ name, line: i + 1, lines: end - i + 1, file: filePath });
  }
  return out;
}

// ---------------------------------------------------------------------------
// Keys, listing, checking
// ---------------------------------------------------------------------------

/** Stable identity: file::name, with #2/#3 for same-named functions in a file. */
export function keyFunctions(functions) {
  const seen = new Map();
  return functions.map((f) => {
    const base = `${f.file}::${f.name}`;
    const n = (seen.get(base) ?? 0) + 1;
    seen.set(base, n);
    return { ...f, key: n === 1 ? base : `${base}#${n}` };
  });
}

/**
 * True when a path is a test companion (#996): `*.test.*` files, Rust
 * `#[cfg(test)]` companions (`*_tests.rs`, `tests.rs`, and files under a
 * `tests/` directory such as `utils/fs/tests/stalled.rs`), and the
 * integration-test tree. Shared with check-file-length.mjs so the two
 * ratchets cannot drift on what counts as test code. A production module
 * placed under a `tests/` directory would be exempt here — acceptable,
 * since the Rust `mod tests` convention makes such files test code by
 * construction.
 */
export function isTestCompanion(f) {
  return (
    f.includes(".test.") ||
    f.endsWith("_tests.rs") ||
    path.basename(f) === "tests.rs" ||
    f.startsWith("kervan-core/tests/") ||
    f.startsWith("tests/") ||
    f.includes("/tests/")
  );
}

/** True when a tracked path is production source this ratchet measures. */
export function isScannedSourceFile(f) {
  return (
    !isTestCompanion(f) &&
    !f.startsWith("deploy/") &&
    !f.startsWith("ui/public/vendor/") &&
    SCANNED_EXT.includes(path.extname(f))
  );
}

export function listTrackedSourceFiles(cwd = process.cwd()) {
  const out = execFileSync(
    "git",
    ["ls-files", "*.rs", "*.ts", "*.tsx", "**/*.rs", "**/*.ts", "**/*.tsx"],
    { encoding: "utf8", cwd },
  );
  return [
    ...new Set(
      out
        .split(/\r?\n/)
        .map((f) => f.trim())
        .filter(Boolean)
        .filter(isScannedSourceFile),
    ),
  ];
}

export function loadFunctions(cwd = process.cwd()) {
  const all = [];
  for (const file of listTrackedSourceFiles(cwd)) {
    const abs = path.resolve(cwd, file);
    if (!fs.existsSync(abs)) continue;
    const language = file.endsWith(".rs") ? "rust" : "ts";
    all.push(...extractFunctions(fs.readFileSync(abs, "utf8"), file, language));
  }
  return keyFunctions(all);
}

export function getMax(entry) {
  if (typeof entry === "number")
    return Number.isInteger(entry) && entry > 0 ? entry : null;
  if (entry && typeof entry === "object" && !Array.isArray(entry))
    return Number.isInteger(entry.max) && entry.max > 0 ? entry.max : null;
  return null;
}

export function reasonProse(reason) {
  return typeof reason === "string"
    ? reason.replace(/#\d+/g, "").replace(/\s+/g, "")
    : "";
}

export function validateAllowlist(allowlist) {
  const problems = [];
  if (!allowlist || typeof allowlist !== "object" || Array.isArray(allowlist)) {
    return [
      "top-level value must be a JSON object mapping key -> {max, reason}",
    ];
  }
  for (const [key, entry] of Object.entries(allowlist)) {
    if (getMax(entry) === null) {
      problems.push(
        `${key}: entry must be a positive integer or {"max": <int>, "reason": "<why> (#NNN)"}`,
      );
    } else if (typeof entry === "object") {
      const reason = entry.reason;
      if (typeof reason !== "string" || !reason)
        problems.push(`${key}: object entry is missing a "reason"`);
      else if (!ISSUE_REF.test(reason))
        problems.push(`${key}: reason must reference an issue (#NNN)`);
      else if (reasonProse(reason).length < MIN_REASON_PROSE)
        problems.push(
          `${key}: reason needs ${MIN_REASON_PROSE}+ chars of explanation`,
        );
    }
  }
  return problems;
}

export function checkFunctions({
  allowlist,
  functions,
  maxLines = DEFAULT_MAX_LINES,
}) {
  const failures = [];
  for (const f of functions) {
    if (f.lines <= maxLines) continue;
    const allowed = getMax((allowlist ?? {})[f.key]);
    if (allowed === null)
      failures.push({
        ...f,
        kind: "unlisted",
        allowed: null,
        shortfall: f.lines - maxLines,
      });
    else if (f.lines > allowed)
      failures.push({
        ...f,
        kind: "growth",
        allowed,
        shortfall: f.lines - allowed,
      });
  }
  return failures;
}

export function staleEntries({
  allowlist,
  functions,
  maxLines = DEFAULT_MAX_LINES,
}) {
  const keys = new Set(functions.map((f) => f.key));
  const counts = new Map(functions.map((f) => [f.key, f.lines]));
  return Object.entries(allowlist ?? {}).filter(
    ([key, entry]) =>
      getMax(entry) !== null &&
      (!keys.has(key) || (counts.get(key) ?? 0) <= maxLines),
  );
}

function sortKeys(obj) {
  const out = {};
  for (const k of Object.keys(obj).sort()) out[k] = obj[k];
  return out;
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

export function parseArgs(argv = []) {
  const opts = {
    mode: "check",
    threshold: null,
    path: null,
    reason: null,
    errors: [],
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const eq = arg.indexOf("=");
    const name = eq === -1 ? arg : arg.slice(0, eq);
    const inline = eq === -1 ? null : arg.slice(eq + 1);
    // `--opt value` and `--opt=value` both work (same convention as
    // check-file-length.mjs); a bare `--opt` with no value is an error.
    const valueOf = () => {
      if (inline !== null) return inline;
      const next = argv[i + 1];
      if (next === undefined || next.startsWith("--")) {
        opts.errors.push(`${name} needs a value`);
        return null;
      }
      i++;
      return next;
    };
    if (name === "--list") opts.mode = "list";
    else if (name === "--update") opts.mode = "update";
    else if (name === "--override") {
      opts.mode = "override";
      opts.path = valueOf();
    } else if (name === "--reason") opts.reason = valueOf();
    else if (name === "--threshold") {
      const v = Number(valueOf());
      if (!Number.isInteger(v) || v <= 0)
        opts.errors.push("--threshold needs a positive integer");
      else opts.threshold = v;
    } else if (name === "--help" || name === "-h") opts.mode = "help";
    else opts.errors.push(`unknown argument: ${arg}`);
  }
  return opts;
}

export const USAGE = `Usage:
  node scripts/check-function-length.mjs                 # check (CI)
  node scripts/check-function-length.mjs --list           # enumerate over-limit functions
  node scripts/check-function-length.mjs --update         # lower/remove only
  node scripts/check-function-length.mjs --override <key> --reason "<why> (#NNN)"
  node scripts/check-function-length.mjs --threshold <n>  # override the 300-line limit

Policy: docs/policies/function-length.md`;

export function runCli(argv = [], options = {}) {
  const cwd = options.cwd ?? process.cwd();
  const allowlistPath =
    options.allowlistPath ?? path.resolve(cwd, ALLOWLIST_REL_PATH);
  const load = options.loadFunctions ?? (() => loadFunctions(cwd));
  const stdout = [];
  const stderr = [];
  const finish = (exitCode) => ({
    exitCode,
    stdout: stdout.join("\n"),
    stderr: stderr.join("\n"),
  });
  const opts = parseArgs(argv);
  if (opts.mode === "help") {
    stdout.push(USAGE);
    return finish(0);
  }
  if (opts.errors.length > 0 || (!opts.path && opts.mode === "override")) {
    stderr.push(
      ...(opts.errors.length
        ? opts.errors.map((e) => `error: ${e}`)
        : ["error: --override needs a key"]),
      "",
      USAGE,
    );
    return finish(2);
  }
  const maxLines =
    opts.threshold ??
    (Number(process.env.FUNCTION_MAX_LINES) || DEFAULT_MAX_LINES);
  const allowlist = fs.existsSync(allowlistPath)
    ? JSON.parse(fs.readFileSync(allowlistPath, "utf8"))
    : {};
  const problems = validateAllowlist(allowlist);
  if (problems.length > 0) {
    stderr.push(
      `${ALLOWLIST_REL_PATH} is malformed:`,
      ...problems.map((p) => `  - ${p}`),
    );
    return finish(1);
  }
  const functions = load();

  if (opts.mode === "list") {
    for (const f of functions
      .filter((f) => f.lines > maxLines)
      .sort((a, b) => b.lines - a.lines)) {
      stdout.push(`${f.key}\t${f.lines}\t${f.file}:${f.line}`);
    }
    return finish(0);
  }

  if (opts.mode === "update") {
    const next = {};
    for (const f of functions.filter((f) => f.lines > maxLines)) {
      const entry = allowlist[f.key];
      const allowed = getMax(entry);
      if (allowed === null) {
        stderr.push(
          `refusing --update: ${f.key} is new and over ${maxLines} lines (${f.lines})`,
        );
        return finish(2);
      }
      if (f.lines > allowed) {
        stderr.push(
          `refusing --update: ${f.key} grew ${allowed} -> ${f.lines}`,
        );
        return finish(2);
      }
      next[f.key] =
        f.lines < allowed && entry && typeof entry === "object"
          ? { ...entry, max: f.lines }
          : entry;
    }
    const text = JSON.stringify(sortKeys(next), null, 2) + "\n";
    if (
      !fs.existsSync(allowlistPath) ||
      fs.readFileSync(allowlistPath, "utf8") !== text
    )
      fs.writeFileSync(allowlistPath, text);
    stdout.push(
      `--update: ${Object.keys(next).length} entries (lower/remove only).`,
    );
    return finish(0);
  }

  if (opts.mode === "override") {
    const f = functions.find((f) => f.key === opts.path);
    if (!f) {
      stderr.push(
        `--override refused: no function with key "${opts.path}" in the tree.`,
      );
      return finish(2);
    }
    if (f.lines <= maxLines) {
      stderr.push(
        `--override refused: ${f.key} is ${f.lines} lines, at or under ${maxLines}.`,
      );
      return finish(2);
    }
    if (
      !ISSUE_REF.test(opts.reason ?? "") ||
      reasonProse(opts.reason).length < MIN_REASON_PROSE
    ) {
      stderr.push(
        `--override requires --reason "<why> (#NNN)" with ${MIN_REASON_PROSE}+ chars of prose.`,
      );
      return finish(2);
    }
    allowlist[f.key] = { max: f.lines, reason: opts.reason };
    fs.writeFileSync(
      allowlistPath,
      JSON.stringify(sortKeys(allowlist), null, 2) + "\n",
    );
    stdout.push(
      `Recorded ${f.key} at ${f.lines} lines; reason: ${opts.reason}`,
    );
    return finish(0);
  }

  const failures = checkFunctions({ allowlist, functions, maxLines });
  if (failures.length > 0) {
    stderr.push("Function-length check failed:");
    for (const f of failures) {
      stderr.push(
        `  - ${f.key}: ${f.lines} lines (${f.file}:${f.line}) — ` +
          (f.kind === "unlisted"
            ? `over the ${maxLines}-line limit and not allowlisted. Split it, or record an exception (docs/policies/function-length.md).`
            : `allowlisted at ${f.allowed} (ratchet violation, grew by ${f.shortfall}). Shrink it back or record the growth.`),
      );
    }
    return finish(1);
  }
  const stale = staleEntries({ allowlist, functions, maxLines });
  stdout.push(
    `Function-length check passed (${functions.length} functions scanned, ` +
      `${Object.keys(allowlist).length} allowlisted, limit ${maxLines} lines).`,
  );
  if (stale.length)
    stdout.push(
      `note: ${stale.length} allowlisted ${stale.length === 1 ? "entry is" : "entries are"} stale — run --update to remove.`,
    );
  return finish(0);
}

const invokedDirectly =
  process.argv[1] !== undefined &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (invokedDirectly) {
  const { exitCode, stdout, stderr } = runCli(process.argv.slice(2));
  if (stdout) process.stdout.write(stdout + "\n");
  if (stderr) process.stderr.write(stderr + "\n");
  process.exit(exitCode);
}
