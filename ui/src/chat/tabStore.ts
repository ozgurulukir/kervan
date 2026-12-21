/**
 * Multi-tab persistence and transcript window helpers (#723, #721).
 * Hermetic: every storage call is injected, never `window.localStorage`.
 */
import type { ChatRow, PersistedTab, StorageLike } from "./types";

export const STORAGE_KEY = "kervan-tabs";
export const DEFAULT_MAX_TABS = 5;
export const MAX_TRANSCRIPT_MESSAGES = 300;

export type PersistInput =
  | Iterable<readonly [string, { label?: string }]>
  | Array<{ cwd: string; label?: string }>;

export function savePersistedTabs(
  storage: StorageLike | null | undefined,
  entries: PersistInput,
  active: string | null,
): void {
  if (!storage || typeof storage.setItem !== "function") return;
  const tabs: PersistedTab[] = [];
  const seen = new Set<string>();
  for (const item of entries) {
    const cwd = Array.isArray(item)
      ? item[0]
      : (item as { cwd?: unknown })?.cwd;
    const label = Array.isArray(item)
      ? item[1]?.label
      : (item as { label?: unknown })?.label;
    if (typeof cwd !== "string" || !cwd || cwd === "__default__") continue;
    if (seen.has(cwd)) continue;
    seen.add(cwd);
    tabs.push({ cwd, label: typeof label === "string" ? label : "" });
  }
  try {
    storage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        tabs,
        active: typeof active === "string" ? active : null,
      }),
    );
  } catch {
    // Private browsing / quota errors must not break tab operations.
  }
}

export function loadPersistedTabs(
  storage: StorageLike | null | undefined,
  maxTabs: number = DEFAULT_MAX_TABS,
): { tabs: PersistedTab[]; active: string } | null {
  if (!storage || typeof storage.getItem !== "function") return null;
  const cap =
    typeof maxTabs === "number" && maxTabs > 0 ? maxTabs : DEFAULT_MAX_TABS;
  let parsed: unknown;
  try {
    const raw = storage.getItem(STORAGE_KEY);
    if (!raw) return null;
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object") return null;
  const record = parsed as { tabs?: unknown; active?: unknown };
  if (!Array.isArray(record.tabs)) return null;
  const tabs: PersistedTab[] = [];
  const seen = new Set<string>();
  for (const entry of record.tabs) {
    if (tabs.length >= cap) break;
    if (!entry || typeof entry !== "object") continue;
    const raw = entry as Record<string, unknown>;
    const cwd = typeof raw.cwd === "string" ? raw.cwd.trim() : "";
    if (!cwd || cwd === "__default__" || seen.has(cwd)) continue;
    seen.add(cwd);
    const label =
      typeof raw.label === "string" && raw.label.trim()
        ? raw.label.trim()
        : cwd.split("/").pop() || cwd;
    tabs.push({ cwd, label });
  }
  if (!tabs.length) return null;
  const rawActive =
    typeof record.active === "string" ? record.active.trim() : "";
  const active = seen.has(rawActive)
    ? rawActive
    : (tabs[tabs.length - 1] as PersistedTab).cwd;
  return { tabs, active };
}

export interface TrimResult {
  rows: ChatRow[];
  removed: number;
}

/**
 * Bound the transcript window while protecting rows that own pending state.
 * Returns the surviving rows in original order.
 */
export function trimTranscriptRows(
  rows: readonly ChatRow[],
  limit: number = MAX_TRANSCRIPT_MESSAGES,
  keepIds: ReadonlySet<string> = new Set(),
): TrimResult {
  const cap = limit > 0 ? limit : MAX_TRANSCRIPT_MESSAGES;
  if (rows.length <= cap) return { rows: [...rows], removed: 0 };
  let remaining = rows.length - cap;
  const kept: ChatRow[] = [];
  let removed = 0;
  for (const row of rows) {
    if (remaining > 0 && !keepIds.has(row.id)) {
      remaining -= 1;
      removed += 1;
      continue;
    }
    kept.push(row);
  }
  return { rows: kept, removed };
}
