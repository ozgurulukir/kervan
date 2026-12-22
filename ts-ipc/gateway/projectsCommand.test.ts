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
          "trust.add": {
            success: true,
            entry: { canonical_path: "/tmp/new-ws" },
          },
          projectsNew: { project: { id: "p1" }, session_id: "s1" },
        },
        calls,
      ),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Project Created/);
    assert.match(output, /p1/);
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

  test("a trust warning rolls the unusable entry back (#884)", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const sha = "0123456789abcdef".repeat(4);
    const output = await handleGatewayProjects(
      "new /tmp/missing --trust",
      client(
        {
          "trust.add": {
            success: true,
            warning: "canonical path does not exist",
            entry: { path_sha256: sha },
          },
          "trust.revoke": { success: true, removed: { path_sha256: sha } },
        },
        calls,
      ),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Workspace not trusted/);
    assert.match(output, /rolled back/);
    assert.deepEqual(
      calls.map((c) => c.method),
      ["trust.add", "trust.revoke"],
    );
    assert.deepEqual(calls[1].params, { target: sha });
  });

  test("a trust warning with no entry is reported without a revoke (#884)", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const output = await handleGatewayProjects(
      "new /tmp/missing --trust",
      client(
        {
          "trust.add": {
            success: true,
            warning: "canonical path does not exist",
          },
        },
        calls,
      ),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Trust recorded with a warning/);
    assert.deepEqual(
      calls.map((c) => c.method),
      ["trust.add"],
    );
  });

  test("a quoted path survives the slash parser and reaches trust and create", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const output = await handleGatewayProjects(
      'new "/tmp/with space/demo" "two words" --trust',
      client(
        {
          "trust.add": {
            success: true,
            entry: { canonical_path: "/tmp/with space/demo" },
          },
          projectsNew: { project: { id: "p2" }, session_id: "s2" },
        },
        calls,
      ),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /p2/);
    assert.deepEqual(calls[0].params, {
      path: "/tmp/with space/demo",
      scope: "read-only",
      via: "gateway",
    });
    assert.deepEqual(calls[1].params, {
      cwd: "/tmp/with space/demo",
      description: "two words",
    });
  });

  test("--trust refuses a relative path before granting anything", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const output = await handleGatewayProjects(
      "new relative/path --trust",
      client({}, calls),
      fmt,
      formatError,
      state,
    );
    assert.match(output, /Absolute path required/);
    assert.deepEqual(calls, []);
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

  test("prune reports a refused removal and still removes the rest", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const refusingClient = {
      async request(method: string, params?: unknown) {
        calls.push({ method, params });
        if (method === "projectsList") {
          return {
            projects: [
              { id: "gone1", cwd: "/gone1", exists: false },
              { id: "busy", cwd: "/busy", exists: false },
              { id: "gone2", cwd: "/gone2", exists: false },
            ],
          };
        }
        if ((params as { id_prefix?: string })?.id_prefix === "busy") {
          throw new Error("project has a running team");
        }
        return { removed: true };
      },
    } as any;
    const output = await handleGatewayProjects(
      "prune",
      refusingClient,
      fmt,
      formatError,
      state,
    );
    // The refusal is isolated: both other rows are still removed, and the
    // report names exactly the one that was kept.
    assert.match(output, /Removed: 2/);
    assert.match(output, /⚠ busy: project has a running team/);
    assert.doesNotMatch(output, /gone1:/);
    assert.doesNotMatch(output, /gone2:/);
    assert.deepEqual(
      calls.filter((c) => c.method === "projectsRemove").map((c) => c.params),
      [{ id_prefix: "gone1" }, { id_prefix: "busy" }, { id_prefix: "gone2" }],
    );
  });

  test("tokenizeArgs preserves escaped quotes and unclosed quoted paths (#1291)", async () => {
    const calls: Array<{ method: string; params?: unknown }> = [];
    const ipc = client(
      {
        "trust.add": { entry: { canonical_path: '/tmp/with "q" dir' } },
        projectsNew: { project: { id: "p3" }, session_id: "s3" },
      },
      calls,
    );
    await handleGatewayProjects(
      'new "/tmp/with \\"q\\" dir" --trust',
      ipc,
      fmt,
      formatError,
      { ...state },
    );
    assert.equal(calls[0].method, "trust.add");
    assert.equal((calls[0].params as any).path, '/tmp/with "q" dir');

    const unclosedCalls: Array<{ method: string; params?: unknown }> = [];
    const unclosedIpc = client(
      { projectsNew: { project: { id: "p4" }, session_id: "s4" } },
      unclosedCalls,
    );
    await handleGatewayProjects(
      'new "/tmp/unclosed dir',
      unclosedIpc,
      fmt,
      formatError,
      { ...state },
    );
    assert.equal(unclosedCalls[0].method, "projectsNew");
    assert.equal((unclosedCalls[0].params as any).cwd, "/tmp/unclosed dir");

    const winCalls: Array<{ method: string; params?: unknown }> = [];
    await handleGatewayProjects(
      'new "C:\\new\\project"',
      client(
        { projectsNew: { project: { id: "p5" }, session_id: "s5" } },
        winCalls,
      ),
      fmt,
      formatError,
      { ...state },
    );
    assert.equal((winCalls[0].params as any).cwd, "C:\\new\\project");
  });
});
