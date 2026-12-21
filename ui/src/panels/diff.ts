/**
 * Unified-diff model (#1239, successor of `diffPanel.js` #1160/#1164).
 * Each `diff --git` chunk becomes a collapsible section; `+/−` count
 * only inside hunks (from the `@@` header), so `+++` markers and a
 * `--- `/`+++ ` pair inside a hunk stay content, never phantom files.
 */
export type DiffLineKind = "meta" | "hunk" | "add" | "del" | "context";

export interface DiffSection {
  header: string;
  path: string;
  lines: string[];
  kinds: DiffLineKind[];
  add: number;
  del: number;
  hunks: number;
  isFile: boolean;
}
interface SectionDraft extends DiffSection {
  oldLeft: number;
  newLeft: number;
}

const HUNK_RE = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/;
const HUNK_GATE_RE = /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/;

function stripCr(raw: string): string {
  return raw.endsWith("\r") ? raw.slice(0, -1) : raw;
}

function blankSection(): SectionDraft {
  return {
    header: "",
    path: "",
    lines: [],
    kinds: [],
    add: 0,
    del: 0,
    hunks: 0,
    oldLeft: 0,
    newLeft: 0,
    isFile: false,
  };
}

export function diffFileSections(diffText: string): DiffSection[] {
  const secs: SectionDraft[] = [];
  let cur: SectionDraft | null = null;
  const all = diffText.split("\n");
  let sawGitHeader = false;
  for (let idx = 0; idx < all.length; idx++) {
    const line = stripCr(all[idx] ?? "");
    const next = stripCr(all[idx + 1] ?? "");
    const active = cur !== null && (cur.oldLeft > 0 || cur.newLeft > 0);
    // Headerless `diff -u` boundary (`--- ` + `+++ ` outside a hunk);
    // once a `diff --git` header is seen, git diffs split on those only.
    const boundary =
      !sawGitHeader &&
      line.startsWith("--- ") &&
      next.startsWith("+++ ") &&
      !active &&
      cur !== null &&
      cur.lines.length > 0;
    if (line.startsWith("diff --git ") || boundary) {
      if (cur) secs.push(cur);
      cur = blankSection();
      if (line.startsWith("diff --git ")) {
        cur.header = line;
        cur.isFile = true;
        sawGitHeader = true;
      }
    }
    if (!cur) cur = blankSection();
    const hunk = line.match(HUNK_RE);
    let kind: DiffLineKind = "meta";
    if (hunk) {
      cur.hunks++;
      cur.isFile = true;
      cur.oldLeft = hunk[2] === undefined ? 1 : Number(hunk[2]);
      cur.newLeft = hunk[4] === undefined ? 1 : Number(hunk[4]);
      kind = "hunk";
    } else if (active && line.startsWith("+")) {
      cur.add++;
      if (cur.newLeft > 0) cur.newLeft--;
      kind = "add";
    } else if (active && line.startsWith("-")) {
      cur.del++;
      if (cur.oldLeft > 0) cur.oldLeft--;
      kind = "del";
    } else if (active && line.startsWith(" ")) {
      if (cur.oldLeft > 0) cur.oldLeft--;
      if (cur.newLeft > 0) cur.newLeft--;
      kind = "context";
    } else if (!active && line.startsWith("+++ ")) {
      // Headerless `diff -u` also names the file; slice, not split, so
      // paths with spaces (renames too) survive.
      if (!cur.path) {
        cur.path = line.startsWith("+++ b/")
          ? line.slice("+++ b/".length)
          : line.slice("+++ ".length);
      }
      cur.isFile = true;
    } else if (!/^(diff |index |--- |\+\+\+ |@@)/.test(line)) {
      kind = "context";
    }
    cur.lines.push(line);
    cur.kinds.push(kind);
  }
  if (cur) secs.push(cur);
  for (const s of secs) {
    if (!s.path && s.header) {
      const m = s.header.match(/^diff --git a\/(.*) b\/(.*)$/);
      s.path = m ? (m[2] ?? "") : s.header.slice("diff --git ".length);
    }
    if (!s.path) s.path = "(diff)";
  }
  return secs;
}

/**
 * The card's diff gate (#1164): markers must start a line (`diff --git`,
 * `--- a/`/`+++ b/`, or a hunk header) so mid-line prose never
 * collapses a card behind a mislabeled summary.
 */
export function looksLikeDiff(text: unknown): text is string {
  if (typeof text !== "string") return false;
  for (const raw of text.split("\n")) {
    const line = stripCr(raw);
    if (
      line.startsWith("diff --git ") ||
      line.startsWith("--- a/") ||
      line.startsWith("+++ b/") ||
      HUNK_GATE_RE.test(line)
    )
      return true;
  }
  return false;
}

export interface DiffSummary {
  add: number;
  del: number;
  files: number;
  hunks: number;
  label: string;
}

/** One line of card summary, aggregated from the rendered sections. */
export function diffSummary(text: string): DiffSummary {
  let add = 0;
  let del = 0;
  let hunks = 0;
  let files = 0;
  for (const sec of diffFileSections(text)) {
    if (!sec.isFile) continue;
    add += sec.add;
    del += sec.del;
    hunks += sec.hunks;
    files++;
  }
  if (files === 0) files = 1;
  return {
    add,
    del,
    files,
    hunks,
    label:
      "+" +
      add +
      " \u2212" +
      del +
      " \u00B7 " +
      files +
      (files === 1 ? " file" : " files") +
      " \u00B7 " +
      hunks +
      (hunks === 1 ? " hunk" : " hunks"),
  };
}

/** Per-section `+N −M · K hunks` heading text (hunks omitted when zero). */
export function diffSectionMeta(sec: DiffSection): string {
  return (
    "+" +
    sec.add +
    " \u2212" +
    sec.del +
    (sec.hunks
      ? " \u00B7 " + sec.hunks + (sec.hunks === 1 ? " hunk" : " hunks")
      : "")
  );
}

/** Index of the section that starts open: first WITH a file header. */
export function diffOpenIndex(sections: readonly DiffSection[]): number {
  const idx = sections.findIndex((s) => s.header);
  return idx >= 0 ? idx : 0;
}
