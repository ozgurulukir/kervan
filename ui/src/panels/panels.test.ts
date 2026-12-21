import { describe, expect, it } from "vitest";
import {
  cronJobsOf,
  cronRowModel,
  historyCount,
  mcpRefreshStatus,
  mcpRowModel,
  mcpServersOf,
  mcpStateColor,
  memoriesOf,
  memoryRowModel,
  taskRowModel,
  taskStatusColor,
  tasksOf,
} from "./panels";

describe("memoryRowModel", () => {
  it("prefers content over text and appends the category", () => {
    expect(
      memoryRowModel({ id: "1", content: "c", text: "t", category: "fact" }),
    ).toEqual({ text: "c", idLine: "1 \u00B7 fact" });
    expect(memoryRowModel({ text: "t" })).toEqual({ text: "t", idLine: "" });
  });
});

describe("cronRowModel", () => {
  it("falls back to the id and truncates the prompt preview", () => {
    const row = cronRowModel({
      id: "j1",
      schedule: "0 9 * * *",
      enabled: true,
      prompt: "x".repeat(80),
    });
    expect(row.name).toBe("j1");
    expect(row.enabled).toBe(true);
    expect(row.promptPreview).toHaveLength(60);
  });
});

describe("mcpStateColor", () => {
  it("maps the legacy state palette", () => {
    expect(mcpStateColor("ready")).toBe("var(--green)");
    expect(mcpStateColor("connecting")).toBe("var(--accent)");
    expect(mcpStateColor("failed")).toBe("var(--red)");
    expect(mcpStateColor("disconnected")).toBe("var(--red)");
    expect(mcpStateColor("whatever")).toBe("var(--text-dim)");
  });
});

describe("mcpRowModel", () => {
  it("builds target and meta from command, args, and runtime", () => {
    const row = mcpRowModel({
      name: "srv",
      server_type: "stdio",
      source: "user",
      command: "node",
      args: ["server.js"],
      runtime: { state: "ready", tool_count: 4, restarts: 1, reason: "" },
    });
    expect(row).toMatchObject({
      name: "srv",
      color: "var(--green)",
      target: "node server.js",
      meta: "ready \u2014 4 tools \u2014 1 restarts",
    });
  });

  it("falls back to the url and dims disabled servers", () => {
    const row = mcpRowModel({
      name: "remote",
      url: "https://example.invalid/mcp",
      disabled: true,
    });
    expect(row.target).toBe("https://example.invalid/mcp");
    expect(row.color).toBe("var(--text-dim)");
    expect(row.meta).toBe("");
  });

  it("ellipsizes long targets at 60 chars", () => {
    const row = mcpRowModel({ name: "s", url: "u".repeat(80) });
    expect(row.target).toHaveLength(61);
    expect(row.target.endsWith("\u2026")).toBe(true);
  });
});

describe("taskRowModel", () => {
  it("tones running/failed and allows stopping only running tasks", () => {
    expect(taskRowModel({ id: "t", status: "running" })).toMatchObject({
      tone: "running",
      canStop: true,
    });
    expect(taskRowModel({ id: "t", status: "failed" }).tone).toBe("failed");
    expect(taskRowModel({ id: "t" })).toMatchObject({
      status: "unknown",
      tone: "other",
      canStop: false,
    });
    expect(taskStatusColor("running")).toBe("var(--green)");
    expect(taskStatusColor("failed")).toBe("var(--red)");
    expect(taskStatusColor("other")).toBe("var(--text-dim)");
  });
});

describe("historyCount and mcpRefreshStatus", () => {
  it("keeps the legacy parseInt-or-50 semantics", () => {
    expect(historyCount("12")).toBe(12);
    expect(historyCount("0")).toBe(50);
    expect(historyCount("abc")).toBe(50);
    expect(historyCount(undefined)).toBe(50);
  });

  it("names the refreshing target", () => {
    expect(mcpRefreshStatus("srv")).toBe("Refreshing srv\u2026");
    expect(mcpRefreshStatus(null)).toBe("Refreshing all servers\u2026");
  });
});

describe("reply normalizers", () => {
  it("filter malformed rows", () => {
    expect(memoriesOf([{ id: "1" }, 3])).toEqual([{ id: "1" }]);
    expect(cronJobsOf("nope")).toEqual([]);
    expect(mcpServersOf({ servers: [{ name: "s" }, null] })).toEqual([
      { name: "s" },
    ]);
    expect(mcpServersOf(null)).toEqual([]);
    expect(tasksOf([{ id: "t" }, "x"])).toEqual([{ id: "t" }]);
  });
});
