/** Unified-diff gate and summary migrated from `diffPanel.js` (#1160/#1164). */
export interface DiffSection {
  header: string;
  path: string;
  lines: string[];
  kinds: string[];
  add: number;
  del: number;
  hunks: number;
  oldLeft: number;
  newLeft: number;
  isFile: boolean;
}

interface MutableSection extends DiffSection {
  oldLeft: number;
  newLeft: number;
}

function blankSection(): MutableSection {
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
  const secs: DiffSection[] = [];
  let cur: MutableSection | null = null;
  let sawGitHeader = false;
  const all = String(diffText ?? "").split("\n");
  for (let idx = 0; idx < all.length; idx++) {
    const raw = all[idx] ?? "";
    const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    const nextRaw = all[idx + 1] ?? "";
    const next = nextRaw.endsWith("\r") ? nextRaw.slice(0, -1) : nextRaw;
    const active = cur !== null && (cur.oldLeft > 0 || cur.newLeft > 0);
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
    const hunk = line.match(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/);
    let kind = "meta";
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
  for (const sec of secs) {
    if (!sec.path && sec.header) {
      const match = sec.header.match(/^diff --git a\/(.*) b\/(.*)$/);
      sec.path = match
        ? (match[2] ?? "")
        : sec.header.slice("diff --git ".length);
    }
    if (!sec.path) sec.path = "(diff)";
  }
  return secs;
}

export function looksLikeDiff(text: unknown): boolean {
  if (typeof text !== "string") return false;
  for (const raw of text.split("\n")) {
    const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    if (
      line.startsWith("diff --git ") ||
      line.startsWith("--- a/") ||
      line.startsWith("+++ b/") ||
      /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/.test(line)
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

export function diffSummary(text: unknown): DiffSummary {
  let add = 0;
  let del = 0;
  let hunks = 0;
  let files = 0;
  for (const sec of diffFileSections(String(text ?? ""))) {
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
