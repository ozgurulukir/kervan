import { describe, expect, it } from "vitest";
import {
  MAX_TRANSCRIPT_MESSAGES,
  STORAGE_KEY,
  loadPersistedTabs,
  savePersistedTabs,
  trimTranscriptRows,
} from "./tabStore";
import type { ChatRow, StorageLike } from "./types";

function memoryStorage(initial: Record<string, string> = {}) {
  const data = new Map(Object.entries(initial));
  const storage: StorageLike = {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
  return { storage, data };
}

const row = (id: string): ChatRow => ({ kind: "system", id, text: id });

describe("tab persistence", () => {
  it("persists unique non-default tabs and active cwd", () => {
    const { storage, data } = memoryStorage();
    savePersistedTabs(
      storage,
      [
        ["/a", { label: "Alpha" }],
        ["/a", { label: "again" }],
        ["__default__", { label: "placeholder" }],
        ["/b", { label: "" }],
      ],
      "/b",
    );
    expect(JSON.parse(data.get(STORAGE_KEY) ?? "{}")).toEqual({
      tabs: [
        { cwd: "/a", label: "Alpha" },
        { cwd: "/b", label: "" },
      ],
      active: "/b",
    });
  });

  it("validates malformed storage, dedupes, caps, and resolves active", () => {
    const { storage } = memoryStorage({
      [STORAGE_KEY]: JSON.stringify({
        tabs: [
          null,
          { cwd: " /one ", label: "  One  " },
          { cwd: "/one", label: "dup" },
          { cwd: "/two", label: "" },
          { cwd: "__default__" },
          { cwd: "/three" },
        ],
        active: "/missing",
      }),
    });
    expect(loadPersistedTabs(storage, 2)).toEqual({
      tabs: [
        { cwd: "/one", label: "One" },
        { cwd: "/two", label: "two" },
      ],
      active: "/two",
    });
    expect(
      loadPersistedTabs(memoryStorage({ [STORAGE_KEY]: "not-json" }).storage),
    ).toBeNull();
    expect(
      loadPersistedTabs(
        memoryStorage({ [STORAGE_KEY]: JSON.stringify({ tabs: [] }) }).storage,
      ),
    ).toBeNull();
  });
});

describe("transcript window", () => {
  it("trims oldest rows while protecting keep ids", () => {
    expect(MAX_TRANSCRIPT_MESSAGES).toBe(300);
    const rows = [row("1"), row("2"), row("3"), row("4"), row("5")];
    const result = trimTranscriptRows(rows, 3, new Set(["1"]));
    expect(result.removed).toBe(2);
    expect(result.rows.map((r) => r.id)).toEqual(["1", "4", "5"]);
    expect(trimTranscriptRows(rows, 5).removed).toBe(0);
  });
});
