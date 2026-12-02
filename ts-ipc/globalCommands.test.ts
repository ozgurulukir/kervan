import assert from "node:assert/strict";
import { describe, test } from "node:test";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { unixSocketTest } from "./socketTestSupport.js";
import {
  GLOBAL_COMMANDS,
  isGlobalCommand,
  recoverySteps,
} from "./cli/globalCommands.js";
import {
  reloadDaemonConfig,
  type RecoveryClient,
} from "./cli/configRecovery.js";
import { workspaceUntrustedMessage } from "./trust.js";

describe("global command exemption list (#370)", () => {
  // The dispatcher in cli.ts runs these before the session path, i.e. before
  // any `initialize` — which is the only place the workspace trust gate can
  // bite. These assertions are the executable version of that contract.
  test("recovery commands bypass the gate", () => {
    const exempt: string[][] = [
      ["trust", "add", "/tmp/ws"],
      ["trust", "list"],
      ["trust", "revoke", "/tmp/ws"],
      ["config", "reload"],
      ["doctor"],
      ["doctor", "--probe"],
      ["-v"],
      ["--version"],
      ["completion", "bash"],
    ];
    for (const argv of exempt) {
      assert.equal(
        isGlobalCommand(argv),
        true,
        `${argv.join(" ")} must be exempt`,
      );
    }
  });

  test("workspace-scoped commands do not bypass the gate", () => {
    const gated: string[][] = [
      // Session start / one-shot prompt.
      [],
      ["skills", "status"],
      ["health"],
      ["-p", "hello"],
      ["hello"],
      ["--resume"],
      // Not part of the recovery path: mutating config and mesh/team work all
      // open a session or touch workspace state.
      ["config", "set", "model", "x"],
      ["config"],
      ["mesh", "status"],
      ["init"],
    ];
    for (const argv of gated) {
      assert.equal(
        isGlobalCommand(argv),
        false,
        `${argv.join(" ") || "(no args)"} must stay gated`,
      );
    }
  });

  test("every remediation command is genuinely exempt", () => {
    const steps = recoverySteps("/tmp/ws");
    assert.deepEqual(steps, [
      "kervan trust add '/tmp/ws'",
      "kervan config reload",
    ]);
    for (const step of steps) {
      const argv = step.replace(/^kervan\s+/, "").split(/\s+/);
      assert.equal(
        isGlobalCommand(argv),
        true,
        `remediation names a gated command: ${step}`,
      );
    }
  });

  test("fail-closed message names only working commands, in order", () => {
    const message = workspaceUntrustedMessage({
      code: "workspace_untrusted",
      canonical_path: "/tmp/ws",
      reason: "moved",
    });
    const grant = message.indexOf("kervan trust add '/tmp/ws'");
    const reload = message.indexOf("kervan config reload");
    assert.ok(grant >= 0, message);
    assert.ok(reload > grant, `grant must come first:\n${message}`);
    // #370: the env var is a daemon-startup one-shot; the message must say so
    // instead of implying it works for CLI invocations.
    assert.match(
      message,
      /KERVAN_TRUST_WORKSPACE=1 is a daemon-startup one-shot only/,
      message,
    );
    assert.doesNotMatch(message, /or restart the daemon/, message);
  });

  test("the documented list has a one-line justification per entry", () => {
    for (const entry of GLOBAL_COMMANDS) {
      assert.ok(entry.command.length > 0);
      assert.ok(
        entry.why.length > 10,
        `${entry.command} needs a workspace-independence reason`,
      );
    }
  });
});

describe("kervan config reload recovery path (#370)", () => {
  /** A fake daemon: records the first request and answers it. */
  function serve(
    socketPath: string,
    reply: (method: string) => string,
    onClose: () => void,
  ): net.Server {
    const server = net.createServer((socket) => {
      socket.on("data", (chunk: Buffer) => {
        const req = JSON.parse(chunk.toString().split("\n")[0] ?? "{}");
        socket.write(`${reply(req.method)}\n`);
      });
      socket.on("close", onClose);
    });
    server.listen(socketPath);
    return server;
  }

  function tmpSocket(tag: string): string {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "k370-"));
    return path.join(dir, `${tag}.sock`);
  }

  unixSocketTest(
    "sends config.reload as the first request — never initialize",
    async () => {
      const socketPath = tmpSocket("reload");
      const seen: string[] = [];
      const server = serve(
        socketPath,
        (method) => {
          seen.push(method);
          return JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            result: { success: true, non_reloadable_ignored: ["api_type"] },
          });
        },
        () => {},
      );
      await new Promise<void>((r) => setTimeout(r, 50));

      const outcome = await reloadDaemonConfig(socketPath);
      assert.deepEqual(seen, ["config.reload"], "no initialize handshake");
      assert.deepEqual(outcome, {
        status: "reloaded",
        nonReloadableIgnored: ["api_type"],
      });

      await new Promise<void>((r) => server.close(() => r()));
    },
  );

  unixSocketTest(
    "reports a pre-#370 daemon instead of pretending it reloaded",
    async () => {
      const socketPath = tmpSocket("stale");
      const server = serve(
        socketPath,
        () =>
          JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            error: {
              code: -32600,
              message: "Expected 'initialize' as first request",
            },
          }),
        () => {},
      );
      await new Promise<void>((r) => setTimeout(r, 50));

      const outcome = await reloadDaemonConfig(socketPath);
      assert.equal(outcome.status, "stale-daemon");

      await new Promise<void>((r) => server.close(() => r()));
    },
  );

  test("treats an absent daemon as nothing to reload", async () => {
    const socketPath = path.join(os.tmpdir(), "k370-absent", "none.sock");
    fs.mkdirSync(path.dirname(socketPath), { recursive: true });
    const client: RecoveryClient = {
      connect: async () => {
        throw Object.assign(new Error("connect ENOENT"), { code: "ENOENT" });
      },
      request: async () => assert.fail("must not send a request"),
      disconnect: async () => {},
    };
    const outcome = await reloadDaemonConfig(socketPath, client);
    assert.equal(outcome.status, "no-daemon");
  });
});
