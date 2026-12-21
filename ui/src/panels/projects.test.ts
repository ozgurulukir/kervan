import { describe, expect, it } from "vitest";
import {
  homeIsActive,
  newWorkspaceCommand,
  partitionProjects,
  projectRowModel,
  pruneCommand,
  pruneConfirmMessage,
  quoteArg,
  removeCommand,
  removeConfirmMessage,
  shortenPath,
} from "./projects";

describe("shortenPath", () => {
  it("keeps short paths and ellipsizes long ones to the last 27 chars", () => {
    expect(shortenPath("/home/u/proj")).toBe("/home/u/proj");
    const long = "/" + "a".repeat(40);
    expect(shortenPath(long)).toBe("\u2026" + "a".repeat(27));
    expect(shortenPath(long)).toHaveLength(28);
  });
});

describe("quoteArg", () => {
  it("leaves plain args untouched and quotes whitespace or leading dash", () => {
    expect(quoteArg("/plain/path")).toBe("/plain/path");
    expect(quoteArg("/path with space")).toBe('"/path with space"');
    expect(quoteArg("-leading")).toBe('"-leading"');
    expect(quoteArg('say "hi" there')).toBe("'say \"hi\" there'");
  });
});

describe("homeIsActive", () => {
  it("matches the home sentinels and the home session id", () => {
    expect(homeIsActive("__home__")).toBe(true);
    expect(homeIsActive("__default__")).toBe(true);
    expect(homeIsActive("/some/tab", "home")).toBe(true);
    expect(homeIsActive("/some/tab", "s1")).toBe(false);
    expect(homeIsActive(null)).toBe(false);
  });
});

describe("projectRowModel", () => {
  it("builds an openable active row", () => {
    const model = projectRowModel(
      { id: "p1", cwd: "/ws/one", description: "One" },
      "/ws/one",
    );
    expect(model).toMatchObject({
      id: "p1",
      name: "One",
      cwd: "/ws/one",
      isActive: true,
      isMissing: false,
      removeBlocked: false,
    });
  });

  it("marks exists===false rows missing and tolerates a missing cwd", () => {
    const model = projectRowModel({ id: "p2", exists: false }, "/ws/one");
    expect(model.isMissing).toBe(true);
    expect(model.cwd).toBe("");
    expect(model.isActive).toBe(false);
    expect(model.name).toBe("p2");
  });

  it("blocks removal while an active team uses the workspace", () => {
    const model = projectRowModel(
      { id: "p3", cwd: "/ws", active_teams: ["team-1"] },
      null,
    );
    expect(model.removeBlocked).toBe(true);
    expect(model.removeTitle).toMatch(/active team/);
  });
});

describe("partitionProjects", () => {
  it("skips the pinned home entry and splits live from dead", () => {
    const { live, dead, gateOff } = partitionProjects([
      { id: "home", cwd: "/home" },
      { id: "a", cwd: "/a" },
      { id: "b", cwd: "/b", exists: false },
      { id: "c", cwd: "/c", trust_scope: "off" },
    ]);
    expect(live.map((p) => p.id)).toEqual(["a", "c"]);
    expect(dead.map((p) => p.id)).toEqual(["b"]);
    expect(gateOff).toMatch(/Trust gate off/);
  });

  it("handles null and malformed input", () => {
    expect(partitionProjects(undefined)).toEqual({
      live: [],
      dead: [],
      gateOff: null,
    });
    expect(partitionProjects(null).live).toEqual([]);
  });
});

describe("slash commands", () => {
  it("builds remove and prune commands with confirm text", () => {
    expect(removeCommand({ id: "p1" })).toBe("/projects remove p1");
    expect(removeConfirmMessage({ id: "p1", description: "One" })).toContain(
      "Remove One",
    );
    expect(pruneCommand()).toBe("/projects prune");
    expect(pruneConfirmMessage(2)).toContain("Remove 2 workspace(s)");
  });

  it("builds the new-workspace command with trust scope and quoting", () => {
    expect(
      newWorkspaceCommand({ path: "/ws/new", description: "New WS" }),
    ).toBe('/projects new /ws/new "New WS" --trust --scope read-only');
    expect(newWorkspaceCommand({ path: "/ws/new", scope: "full" })).toBe(
      "/projects new /ws/new --trust --scope full",
    );
    expect(newWorkspaceCommand({ path: "  " })).toBeNull();
  });
});
