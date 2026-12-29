/** Stream-UX pure helpers migrated from `stream-ux.js` (#1237). */
import { marked } from "marked";

export const STREAM_STICK_THRESHOLD_PX = 96;

export interface ScrollMetrics {
  scrollHeight: number;
  scrollTop: number;
  clientHeight: number;
}

export function bottomGap(el: ScrollMetrics): number {
  return el.scrollHeight - el.scrollTop - el.clientHeight;
}

export function isNearBottom(
  el: ScrollMetrics | null | undefined,
  threshold: number = STREAM_STICK_THRESHOLD_PX,
): boolean {
  if (!el) return true;
  return bottomGap(el) <= threshold;
}

export interface RenderScheduler {
  readonly pending: boolean;
  request(run: () => void): void;
  flush(): boolean;
  cancel(): void;
}

/** rAF-coalescing scheduler: at most one frame in flight, latest run wins. */
export function createRenderScheduler(
  scheduleFrame: (callback: () => void) => void,
): RenderScheduler {
  let pendingRun: (() => void) | null = null;
  let frameQueued = false;

  const fire = () => {
    frameQueued = false;
    const run = pendingRun;
    pendingRun = null;
    run?.();
  };

  return {
    get pending() {
      return frameQueued;
    },
    request(run) {
      pendingRun = run;
      if (!frameQueued) {
        frameQueued = true;
        scheduleFrame(fire);
      }
    },
    flush() {
      if (!frameQueued) return false;
      frameQueued = false;
      const run = pendingRun;
      pendingRun = null;
      run?.();
      return true;
    },
    cancel() {
      frameQueued = false;
      pendingRun = null;
    },
  };
}

interface SettleCandidate {
  index: number;
  before: string;
  after: string | null;
  unresolved: number;
}

const REF_DEFINITION = /^[ \t]{0,3}\[([^\]]+)\]:[ \t]*\S+/;
const FULL_REF = /\[[^\]\n]*\]\[([^\]\n]*)\]/g;
const SHORTCUT_REF = /\[([^\]\n]+)\]/g;
const TASK_CHECKBOX =
  /^([ \t]*(?:[-*+]|\d{1,9}[.)])[ \t]+)\[[ xX]\](?=[ \t]+\S)/;
const FENCE_OPEN = /^(`{3,}|~{3,})([^\n]*)$/;
const FENCE_CLOSE = /^([`~]+)[ \t\r]*$/;

function normalizeLabel(label: string): string {
  return label.trim().replace(/\s+/g, " ").toLowerCase();
}

/** Normalized label when `line` is a link reference definition per marked. */
function referenceDefinitionLabel(line: string): string | null {
  if (!REF_DEFINITION.test(line)) return null;
  try {
    const tokens = marked.lexer(line, { gfm: true });
    const first = tokens[0];
    return tokens.length === 1 && first?.type === "def"
      ? normalizeLabel(first.tag ?? "")
      : null;
  } catch {
    return null;
  }
}

function fenceOpener(body: string): string | null {
  const match = body.match(FENCE_OPEN);
  const marker = match?.[1];
  if (!marker) return null;
  // Backtick fences cannot contain backticks in the info string (same-line
  // closing marker = inline code); tilde fences can, so they stay open.
  return marker.startsWith("`") && (match?.[2] ?? "").includes("`")
    ? null
    : marker;
}

function closesFence(body: string, marker: string): boolean {
  const run = body.match(FENCE_CLOSE)?.[1];
  return (
    run !== undefined && run[0] === marker[0] && run.length >= marker.length
  );
}

function scanSettleCandidates(text: string): SettleCandidate[] {
  const candidates: SettleCandidate[] = [];
  const defined = new Set<string>();
  const pending = new Map<string, number>();
  const registerUsage = (key: string) => {
    if (!defined.has(key)) pending.set(key, (pending.get(key) ?? 0) + 1);
  };

  let fence: string | null = null;
  let lastNonBlank = "";
  let blankEnd = -1;
  const pushCandidate = (after: string | null) => {
    candidates.push({
      index: blankEnd,
      before: lastNonBlank,
      after,
      unresolved: pending.size,
    });
  };
  let idx = 0;

  while (idx <= text.length) {
    const nl = text.indexOf("\n", idx);
    const end = nl === -1 ? text.length : nl;
    const line = text.slice(idx, end);
    if (nl === -1 && line === "") break;
    const lead = line.length - line.trimStart().length;
    const body = line.slice(lead);

    if (!fence && nl !== -1 && line.trim() === "") {
      blankEnd = nl + 1;
    } else {
      if (blankEnd !== -1) {
        pushCandidate(line);
        blankEnd = -1;
      }
      if (fence) {
        if (lead <= 3 && closesFence(body, fence)) {
          fence = null;
        }
      } else if (
        lead <= 3 &&
        (body.startsWith("```") || body.startsWith("~~~"))
      ) {
        fence = fenceOpener(body);
      } else {
        const key = referenceDefinitionLabel(line);
        if (key !== null) {
          defined.add(key);
          pending.delete(key);
        } else {
          // GFM task checkboxes are parsed as inputs, never as reference links.
          const clean = line
            .replace(/`[^`\n]*`/g, "")
            .replace(TASK_CHECKBOX, "$1   ");
          const rest = clean.replace(FULL_REF, (match, refLabel: string) => {
            const label = refLabel || match.slice(1, match.indexOf("]"));
            registerUsage(normalizeLabel(label));
            return " ".repeat(match.length);
          });
          for (const m of rest.matchAll(SHORTCUT_REF)) {
            const label = m[1] ?? "";
            if (rest[(m.index ?? 0) + m[0].length] === "(") continue;
            if (/^[^\s\[\]]+$/.test(label))
              registerUsage(normalizeLabel(label));
          }
        }
      }
      lastNonBlank = line;
    }
    if (nl === -1) break;
    idx = nl + 1;
  }
  if (blankEnd !== -1) pushCandidate(null);
  return candidates;
}

/** Reference definition lines from `text`, outside fenced code blocks. */
export function collectDefinitions(text: string): string {
  const lines: string[] = [];
  let fence: string | null = null;
  for (const line of text.split(/\r?\n/)) {
    const lead = line.length - line.trimStart().length;
    const body = line.slice(lead);
    if (fence) {
      if (lead <= 3 && closesFence(body, fence)) {
        fence = null;
      }
      continue;
    }
    if (lead <= 3 && (body.startsWith("```") || body.startsWith("~~~"))) {
      fence = fenceOpener(body);
      continue;
    }
    if (referenceDefinitionLabel(line) !== null) lines.push(line);
  }
  return lines.join("\n");
}

/**
 * Fence-aware markdown settle boundary: index just past the last blank line
 * outside any fenced code block (`0` = nothing settled yet).
 */
export function findSettleIndex(text: string): number {
  const candidates = scanSettleCandidates(text);
  return candidates.length > 0 ? candidates[candidates.length - 1].index : 0;
}

function lineShape(line: string): { lead: number; body: string } {
  const lead = line.length - line.trimStart().length;
  return { lead, body: line.slice(lead) };
}

function listKind(body: string): "bullet" | "ordered" | null {
  if (/^[-*+]\s+\S/.test(body)) return "bullet";
  if (/^\d{1,9}[.)]\s+\S/.test(body)) return "ordered";
  return null;
}

/**
 * Settle boundary that keeps unresolved reference definitions and
 * blank-line-spanning lists / indented code blocks in the active tail.
 */
export function findSafeSettleIndex(text: string): number {
  let safe = 0;
  for (const c of scanSettleCandidates(text)) {
    if (c.unresolved > 0) continue;
    const before = lineShape(c.before);
    const kind = before.lead <= 3 ? listKind(before.body) : null;
    if (kind || before.lead >= 4) {
      if (c.after === null) continue;
      const next = lineShape(c.after);
      const nextKind = next.lead <= 3 ? listKind(next.body) : null;
      if (
        (kind && (nextKind === kind || next.lead >= 2)) ||
        (before.lead >= 4 && next.lead >= 4)
      ) {
        continue;
      }
    }
    safe = c.index;
  }
  return safe;
}
