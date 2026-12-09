import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createRejectionLog, loggable } from "./rejectionLog.js";
import * as wsRejectModule from "./wsReject.js";
import {
  admitCwd,
  CLOSE_DAEMON_INCOMPATIBLE,
  CLOSE_QUIT,
  CLOSE_SESSION_NOT_ALLOWED,
  CLOSE_TRUST_DENIED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  QUIT_REASON,
  WORKSPACE_MISSING_REASON,
  WORKSPACE_OUTSIDE_ROOTS_REASON,
  WORKSPACE_SENSITIVE_REASON,
  WORKSPACE_TRUST_CARD_REASON,
  refuseDaemonIncompatible,
  refuseMissingWorkspace,
  refuseSession,
  refuseTrustCard,
  refuseTrustDenied,
  refuseWorkspace,
  rejectSocket,
} from "./wsReject.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const publicDir = path.resolve(here, "../public");

interface FakeSocket {
  /** Send and close share one log: ORDER between them is the contract. */
  events: Array<
    | { kind: "send"; data: string }
    | { kind: "close"; code?: number; reason?: string }
  >;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

function fakeSocket(opts: { sendThrows?: boolean } = {}): FakeSocket {
  const ws: FakeSocket = {
    events: [],
    send(data: string) {
      if (opts.sendThrows) throw new Error("socket already closed");
      ws.events.push({ kind: "send", data });
    },
    close(code?: number, reason?: string) {
      ws.events.push({ kind: "close", code, reason });
    },
  };
  return ws;
}

function closedWith(ws: FakeSocket) {
  return ws.events.filter((e) => e.kind === "close").at(-1);
}

function capturingLog() {
  const lines: string[] = [];
  return { lines, log: (_k: string, m: string) => void lines.push(m) };
}

describe("refusing a websocket after the handshake (#779)", () => {
  test("the error frame is sent BEFORE the close, and the close carries the code", () => {
    const ws = fakeSocket();
    rejectSocket(ws, {
      code: CLOSE_WORKSPACE_NOT_ALLOWED,
      reason: "workspace-not-allowed",
      message: "Workspace path is not in the gateway's allowed roots.",
      logMessage: "",
    });
    // One ordered log, because the close-first mutation must fail this test:
    // `hardenSocket` no-ops a send on a non-OPEN socket, so a close first means
    // the browser gets a code with no explanation.
    assert.equal(ws.events.length, 2);
    assert.equal(ws.events[0].kind, "send");
    assert.deepEqual(JSON.parse((ws.events[0] as { data: string }).data), {
      type: "error",
      message: "Workspace path is not in the gateway's allowed roots.",
    });
    assert.equal(ws.events[1].kind, "close");
    assert.equal(closedWith(ws)!.code, 4403);
    assert.equal(closedWith(ws)!.reason, "workspace-not-allowed");
  });

  test("a socket that died before the frame still gets classified", () => {
    const ws = fakeSocket({ sendThrows: true });
    rejectSocket(ws, {
      code: CLOSE_SESSION_NOT_ALLOWED,
      reason: "session-not-allowed",
      message: "nope",
      logMessage: "",
    });
    assert.deepEqual(ws.events, [
      { kind: "close", code: 4401, reason: "session-not-allowed" },
    ]);
  });

  test("every terminal code is distinct and in the application range", () => {
    const codes = [
      CLOSE_SESSION_NOT_ALLOWED,
      CLOSE_WORKSPACE_NOT_ALLOWED,
      CLOSE_TRUST_DENIED,
      CLOSE_DAEMON_INCOMPATIBLE,
    ];
    assert.equal(new Set([...codes, CLOSE_QUIT]).size, codes.length + 1);
    for (const code of codes) {
      // 4000-4999 is the range a browser surfaces verbatim in CloseEvent.code.
      assert.ok(code >= 4000 && code <= 4999, String(code));
    }
    // `/quit` is deliberately outside it: it is a standard clean close, and the
    // reason — not the code — is what tells the client not to reconnect (#783).
    assert.equal(CLOSE_QUIT, 1000);
    assert.match(QUIT_REASON, /\w/);
  });

  test("every refusal logs its own key and closes with its own code", () => {
    const cases: Array<{
      run: (
        ws: FakeSocket,
        log: { log: (k: string, m: string) => void },
      ) => void;
      code: number;
      key: string;
      says: RegExp;
      /**
       * The `{type:"error"}` frame the browser reads. REQUIRED, and `null` only
       * for a refusal that deliberately sends none: an optional field let a case
       * that does send one go unpinned, which is how the frame half of #784 was
       * unasserted until round 2.
       */
      frame: RegExp | null;
    }> = [
      {
        run: (ws, log) =>
          refuseWorkspace(ws, log, "/tmp/outside-root", ["/tmp/roots"]),
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        key: "cwd:/tmp/outside-root",
        says: /allowed roots/,
        // The frame names the config knobs AND the effective roots (#952);
        // the refused client-supplied path is still never echoed (#941).
        frame: /allowed roots.*\/tmp\/roots.*KERVAN_WEB_ALLOWED_ROOTS/,
      },
      {
        // Same code, different sentence — in the log AND in the frame: the
        // operator's fix is to recreate the folder, not to touch
        // `web.allowed_roots` (#784).
        run: (ws, log) =>
          refuseMissingWorkspace(ws, log, "/home/op/Projects/gone"),
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        key: "cwd:/home/op/Projects/gone",
        says: /does not exist/,
        frame: /does not exist/,
      },
      {
        run: (ws, log) => refuseSession(ws, log, "someone-elses"),
        code: CLOSE_SESSION_NOT_ALLOWED,
        key: "session:someone-elses",
        says: /session id/,
        frame: /session ids are not accepted/,
      },
      {
        run: (ws, log) => refuseTrustCard(ws, log, "/etc"),
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        key: "card:/etc",
        says: /trust card/,
        frame: /not validated/,
      },
      {
        run: (ws, log) => refuseDaemonIncompatible(ws, log),
        code: CLOSE_DAEMON_INCOMPATIBLE,
        key: "daemon:client_id",
        says: /client_id|client id/,
        frame: /did not issue a client id/,
      },
      {
        run: (ws, log) => refuseTrustDenied(ws, log, "/home/op/project"),
        code: CLOSE_TRUST_DENIED,
        key: "trust:/home/op/project",
        says: /trust denied/,
        // The `trustDenied` frame already reached the browser; this refusal adds
        // only the code, and a second error frame would say it twice.
        frame: null,
      },
    ];
    for (const c of cases) {
      const ws = fakeSocket();
      const seen: string[] = [];
      const messages: string[] = [];
      let logged = 0;
      c.run(ws, {
        log: (key: string, message: string) => {
          logged += 1;
          seen.push(key);
          messages.push(message);
          assert.ok(message.length > 0, "a refusal must say something");
        },
      });
      assert.equal(logged, 1, c.key);
      assert.deepEqual(seen, [c.key]);
      // The operator reads this line, so the text is part of the contract:
      // swapping two refusals' messages must fail here.
      assert.equal(messages.length, 1, c.key);
      assert.match(messages[0], c.says, c.key);
      // The operator reads the log line, the browser reads the frame: telling the
      // two cases apart in only one of them is half the #784 fix.
      const sent = ws.events.find((e) => e.kind === "send");
      if (c.frame === null) {
        assert.equal(sent, undefined, `${c.key} must not send a frame`);
      } else {
        assert.ok(sent, `${c.key} must send a frame`);
        const frame = JSON.parse((sent as { data: string }).data) as {
          message: string;
        };
        assert.match(frame.message, c.frame, c.key);
      }
      assert.equal(closedWith(ws)!.code, c.code, c.key);
    }
  });

  test("the trust-denied refusal adds a code but no second frame", () => {
    const ws = fakeSocket();
    refuseTrustDenied(ws, capturingLog(), "/home/op/project");
    // The `trustDenied` frame already reached the browser; a second error frame
    // would describe it twice.
    assert.deepEqual(ws.events, [
      { kind: "close", code: CLOSE_TRUST_DENIED, reason: "trust-denied" },
    ]);
  });
});

describe("which workspace refusal applies (#784)", () => {
  // The two share a close code, so a wrong choice is invisible to the browser and
  // visible only in the log line the operator greps: "outside the allowed roots"
  // for a directory that is plainly inside them sent the operator to the config
  // for nothing. Driven through the fake socket because the choice used to live
  // inline in the connection handler, where no test could reach it.
  const log = (lines: string[]) => ({
    log: (_key: string, message: string) => void lines.push(message),
  });

  test("gone, forbidden, and admitted are three different answers", () => {
    // Roots are canonical in production (`loadAllowedRoots` resolves symlinks);
    // resolve them here too, or macOS's `/var` → `/private/var` would fail the
    // admitted case for reasons the code under test is not responsible for.
    const root = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-admit-")),
    );
    const inside = path.join(root, "inside");
    fs.mkdirSync(inside);
    const outside = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-outside-")),
    );
    try {
      // A child of the root that does not exist: this is the #779 case.
      const goneWs = fakeSocket();
      const goneLines: string[] = [];
      assert.equal(
        admitCwd(goneWs, log(goneLines), path.join(root, "deleted"), [root]),
        null,
      );
      assert.equal(goneLines.length, 1);
      assert.match(goneLines[0], /does not exist/, goneLines[0]);
      assert.doesNotMatch(goneLines[0], /allowed roots/);
      assert.equal(closedWith(goneWs)!.code, CLOSE_WORKSPACE_NOT_ALLOWED);

      // Real, but not under the roots.
      const outWs = fakeSocket();
      const outLines: string[] = [];
      assert.equal(admitCwd(outWs, log(outLines), outside, [root]), null);
      assert.equal(outLines.length, 1);
      assert.match(outLines[0], /allowed roots/, outLines[0]);
      assert.doesNotMatch(outLines[0], /does not exist/);
      assert.equal(closedWith(outWs)!.code, CLOSE_WORKSPACE_NOT_ALLOWED);
      assert.equal(closedWith(outWs)!.reason, WORKSPACE_OUTSIDE_ROOTS_REASON);
      assert.equal(closedWith(goneWs)!.reason, WORKSPACE_MISSING_REASON);

      // Admitted: the canonical path comes back and nothing is sent or logged.
      const okWs = fakeSocket();
      const okLines: string[] = [];
      assert.equal(
        admitCwd(okWs, log(okLines), inside, [root]),
        fs.realpathSync(inside),
      );
      assert.deepEqual(okWs.events, []);
      assert.deepEqual(okLines, []);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
      fs.rmSync(outside, { recursive: true, force: true });
    }
  });
});

describe("private directories are refused at admission (#941)", () => {
  const log = (lines: string[]) => ({
    log: (_key: string, message: string) => void lines.push(message),
  });

  test("a refused frame names the effective roots, never the refused path", () => {
    const ws = fakeSocket();
    refuseWorkspace(ws, capturingLog(), "/home/op/.ssh", ["/srv/projects"]);
    const frame = JSON.parse(
      (ws.events.find((e) => e.kind === "send") as { data: string }).data,
    ) as { message: string };
    assert.match(frame.message, /allowed roots/);
    assert.match(frame.message, /KERVAN_WEB_ALLOWED_ROOTS/);
    assert.match(frame.message, /web\.allowed_roots/);
    // #952: the frame names the gateway's EFFECTIVE roots, so an operator whose
    // CLI just reported success can see exactly which list is enforced.
    assert.ok(frame.message.includes("/srv/projects"), frame.message);
    // #941: a client-supplied `?cwd=` is never echoed back, in any spelling.
    for (const clientPath of ["/home/op/.ssh", "/home/op"]) {
      assert.equal(frame.message.includes(clientPath), false, clientPath);
    }
  });

  test("an empty root list still says where the roots would go", () => {
    const ws = fakeSocket();
    refuseWorkspace(ws, capturingLog(), "/tmp/x", []);
    const frame = JSON.parse(
      (ws.events.find((e) => e.kind === "send") as { data: string }).data,
    ) as { message: string };
    assert.match(frame.message, /\(none set\)/);
    assert.match(frame.message, /KERVAN_WEB_ALLOWED_ROOTS/);
  });

  test("dot-dirs and a relocated state root are refused inside the roots", () => {
    const home = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-admit-home-")),
    );
    const state = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-admit-state-")),
    );
    const project = path.join(home, "Github", "kervan");
    const dotDirs = [
      path.join(home, ".ssh"),
      path.join(home, ".aws"),
      path.join(home, ".kervan"),
    ];
    const stateChild = path.join(state, "workspace");
    fs.mkdirSync(project, { recursive: true });
    for (const dir of [...dotDirs, stateChild]) fs.mkdirSync(dir);
    const saved = process.env.KERVAN_HOME;
    try {
      // The non-dot state root is a real path here, as with a relocated
      // KERVAN_HOME; both refusal arms must fire while inside `allowedRoots`.
      process.env.KERVAN_HOME = state;
      for (const secret of [...dotDirs, state, stateChild]) {
        const ws = fakeSocket();
        const lines: string[] = [];
        assert.equal(
          admitCwd(ws, log(lines), secret, [home, state]),
          null,
          secret,
        );
        assert.equal(
          closedWith(ws)!.reason,
          WORKSPACE_SENSITIVE_REASON,
          secret,
        );
        assert.match(lines[0], /private|state/, secret);
        const frame = JSON.parse(
          (ws.events.find((e) => e.kind === "send") as { data: string }).data,
        ) as { message: string };
        assert.equal(frame.message.includes(home), false, secret);
        assert.equal(frame.message.includes(state), false, secret);
      }

      const okWs = fakeSocket();
      const okLines: string[] = [];
      assert.equal(
        admitCwd(okWs, log(okLines), project, [home, state]),
        fs.realpathSync(project),
      );
      assert.deepEqual(okWs.events, []);
      assert.deepEqual(okLines, []);
    } finally {
      if (saved === undefined) delete process.env.KERVAN_HOME;
      else process.env.KERVAN_HOME = saved;
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(state, { recursive: true, force: true });
    }
  });
});

describe("rejection log: throttled, named, and bounded (#779)", () => {
  test("each line names its key, so the storm is identifiable", () => {
    const lines: string[] = [];
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => 0,
    });
    log.log("cwd:/projects/renai", "rejected workspace");
    log.log("cwd:/projects/tandem", "rejected workspace");
    // The first version of this helper dropped the key: every line was the
    // same sentence, which is the one thing an operator cannot act on.
    assert.deepEqual(lines, [
      "rejected workspace (cwd:/projects/renai)",
      "rejected workspace (cwd:/projects/tandem)",
    ]);
  });

  test("client-supplied text is sanitized before it reaches a log line", () => {
    // A forged journal line and a terminal escape sequence, from `?cwd=`.
    const hostile =
      "/tmp/x\n2026-01-01 00:00:00 [ERROR] fake\x1b[31m" + "A".repeat(200);
    assert.equal(loggable(hostile).includes("\n"), false);
    assert.equal(loggable(hostile).includes("\x1b"), false);
    assert.ok(loggable(hostile).length <= 80);
    const lines: string[] = [];
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => 0,
    });
    log.log(`cwd:${hostile}`, "rejected");
    assert.equal(lines[0].includes("\n"), false);
    assert.equal(lines[0].includes("\x1b"), false);
  });

  test("a retry storm is one line per key per window, with the count folded in", () => {
    const lines: string[] = [];
    let now = 1_000;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
      windowMs: 60_000,
    });
    log.log("cwd:/tmp/gone", "[web-auth] rejected workspace");
    for (let i = 0; i < 2_400; i += 1) {
      now += 1_000; // ~2,400 attempts/hour: the measured rate (#779)
      log.log("cwd:/tmp/gone", "[web-auth] rejected workspace");
    }
    assert.equal(
      lines.length,
      41,
      "one line per minute of a 40-minute storm, not 2,401",
    );
    assert.match(lines[1], /\(suppressed 59\)$/);
  });

  test("distinct keys keep their own budget", () => {
    const lines: string[] = [];
    let now = 0;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
    });
    log.log("cwd:/a", "rejected a");
    log.log("cwd:/b", "rejected b");
    log.log("cwd:/a", "rejected a");
    assert.deepEqual(lines, ["rejected a (cwd:/a)", "rejected b (cwd:/b)"]);
  });

  test("a cwd spray cannot grow the key map unboundedly", () => {
    const lines: string[] = [];
    let now = 0;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
      maxKeys: 4,
    });
    for (let i = 0; i < 1_000; i += 1) {
      now += 1;
      log.log(`cwd:/spray-${i}`, "rejected");
    }
    assert.ok(lines.length <= 4 + 1, `logged ${lines.length} lines`);
    assert.ok(
      lines.some((l) => l.includes("distinct values")),
      "the overflow is reported once per window, not per key",
    );
  });

  test("expired entries are swept, so a long-lived gateway keeps per-key detail", () => {
    const lines: string[] = [];
    let now = 0;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
      maxKeys: 2,
    });
    log.log("cwd:/a", "rejected");
    log.log("cwd:/b", "rejected");
    now = 30 * 60_000; // both windows long expired
    log.log("cwd:/deleted-workspace", "rejected");
    // Without the sweep, this key is funnelled into the overflow line for the
    // rest of the process's life and the storming path is never named.
    assert.deepEqual(lines.at(-1), "rejected (cwd:/deleted-workspace)");
  });

  test("a backwards clock step does not freeze a key", () => {
    const lines: string[] = [];
    let now = 1_000_000;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
      windowMs: 60_000,
    });
    log.log("cwd:/a", "rejected");
    now = 0; // NTP steps the clock back past the entry
    log.log("cwd:/a", "rejected");
    assert.equal(lines.length, 2);
  });
});

describe("client/server close-code agreement (#779)", () => {
  // The table half of the contract. What the CLIENT DOES with a code is asserted
  // on its behaviour in `reconnect.test.ts` (it loads `closeCodes.js` and calls
  // `classifyClose`); a regex over a bundle's bytes cannot see a client that
  // stopped classifying, which is the failure this guard exists for.
  test("closeCodes.js carries exactly the codes wsReject.ts sends", () => {
    const src = fs.readFileSync(path.join(publicDir, "closeCodes.js"), "utf-8");
    const table = /TERMINAL_CLOSES\s*=\s*\{([\s\S]*?)\n  \};/.exec(src);
    assert.ok(table, "TERMINAL_CLOSES table not found in closeCodes.js");
    const clientCodes = [...table[1].matchAll(/(\d{4})\s*:/g)]
      .map((m) => Number(m[1]))
      .sort((a, b) => a - b);
    // Enumerated from the module, not transcribed: a new `CLOSE_*` export must
    // fail this test until the client learns to classify it, which is the whole
    // point of the guard (a hand-written list let a fifth code drift silently).
    const serverCodes = Object.entries(wsRejectModule)
      .filter(([name]) => name.startsWith("CLOSE_"))
      .map(([, value]) => value as number)
      .sort((a, b) => a - b);
    assert.ok(serverCodes.length >= 4, `found ${serverCodes.length} CLOSE_*`);
    // The bug was the two halves disagreeing about what a refusal means: the
    // gateway closed silently and the client retried it forever.
    assert.deepEqual(clientCodes, serverCodes);
  });

  test("the client gates 1000 on exactly the reason the gateway sends", () => {
    const src = fs.readFileSync(path.join(publicDir, "closeCodes.js"), "utf-8");
    const entry = /1000:\s*\{([\s\S]*?)\n    \}/.exec(src);
    assert.ok(entry, "no 1000 entry in closeCodes.js");
    const reasons = /reasons:\s*\[([^\]]*)\]/.exec(entry[1]);
    assert.ok(
      reasons,
      "the 1000 entry must name its reason(s): without them a bare clean close parks the tab",
    );
    const why = [...reasons[1].matchAll(/"([^"]*)"/g)].map((m) => m[1]);
    // A wire constant on both sides. When these two disagreed, `/quit` closed
    // with a code the client called transient and the tab came straight back
    // (#783) — a mismatch no code-only assertion can see.
    assert.deepEqual(why, [QUIT_REASON]);
  });

  test("4403 carries cause-specific byReason entries matching wsReject.ts (#937)", () => {
    const src = fs.readFileSync(path.join(publicDir, "closeCodes.js"), "utf-8");
    for (const reason of [
      WORKSPACE_OUTSIDE_ROOTS_REASON,
      WORKSPACE_MISSING_REASON,
      WORKSPACE_TRUST_CARD_REASON,
      WORKSPACE_SENSITIVE_REASON,
    ]) {
      assert.ok(
        src.includes(JSON.stringify(reason)),
        `closeCodes.js missing 4403 byReason entry for ${reason}`,
      );
    }
  });
});
