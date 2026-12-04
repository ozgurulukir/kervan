import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { handleGatewayProjects } from "./commands/projects.js";

const fmt = {
  bold: (s: string) => `**${s}**`,
  code: (s: string) => `\`${s}\``,
} as any;

const formatError = (prefix: string, detail: string) => `${prefix}: ${detail}`;

const state = {
  currentSessionId: "home",
  lastProjectId: null,
  lastProjectSession: null,
} as any;

function client(
  responses: Record<string, unknown>,
  calls: Array<{ method: string; params?: unknown }>,
) {
  return {
    async request(method: string, params?: unknown) {
      calls.push({ method, params });
      const value = responses[method];
      if (value instanceof Error) throw value;
      return value;
    },
  } as any;
}

describe("/projects gateway bridge (#868, #869)", () => {
  test("new --trust grants trust before creating the project", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const output = await handleGatewayProjects(
      "new /tmp/new-ws demo --trust --scope full",
      client(
        {
          "trust.add": { success: true, entry: {} },
          projectsNew: { project_id: "p1", session_id: "s1" },
        },
        calls,
      ),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Project Created/);
    assert.deepEqual(
      calls.map((c) => c.method),
      ["trust.add", "projectsNew"],
    );
    assert.deepEqual(calls[0].params, {
      path: "/tmp/new-ws",
      scope: "full",
      via: "gateway",
    });
    assert.deepEqual(calls[1].params, {
      cwd: "/tmp/new-ws",
      description: "demo",
    });
  });

  test("a failed trust grant does not attempt the create", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const output = await handleGatewayProjects(
      "new /tmp/new-ws --trust",
      client({ "trust.add": new Error("no such directory") }, calls),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Could not trust workspace/);
    assert.deepEqual(
      calls.map((c) => c.method),
      ["trust.add"],
    );
  });

  test("prune removes only rows the daemon marked not openable", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const output = await handleGatewayProjects(
      "prune",
      client(
        {
          projectsList: {
            projects: [
              { id: "live", cwd: "/live", exists: true },
              { id: "gone1", cwd: "/gone1", exists: false },
              { id: "gone2", cwd: "/gone2", exists: false },
              { id: "unknown", cwd: "/unknown" },
            ],
          },
          projectsRemove: { removed: true },
        },
        calls,
      ),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Removed: 2/);
    assert.deepEqual(
      calls.filter((c) => c.method === "projectsRemove").map((c) => c.params),
      [{ id_prefix: "gone1" }, { id_prefix: "gone2" }],
    );
  });
});
