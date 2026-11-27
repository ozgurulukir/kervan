import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { SessionTurnRegistry, terminalStreamType } from "./sessionTurns.js";

// Tests run from the workspace dir (npm test -w kervan-web) or the repo
// root; resolve sources the same way server.test.ts does.
const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
  ? path.resolve("gateways/web/src/server.ts")
  : path.resolve("src/server.ts");
const appPath = fs.existsSync(path.resolve("gateways/web/public/app.js"))
  ? path.resolve("gateways/web/public/app.js")
  : path.resolve("public/app.js");

describe("terminalStreamType", () => {
  test("recognizes exactly the two terminal stream events", () => {
    assert.equal(terminalStreamType("result"), "result");
    assert.equal(terminalStreamType("error"), "error");
    assert.equal(terminalStreamType("assistant_chunk"), null);
    assert.equal(terminalStreamType("tool_use"), null);
    assert.equal(terminalStreamType(undefined), null);
    assert.equal(terminalStreamType(null), null);
  });
});

describe("SessionTurnRegistry (#651 reconnect reconcile)", () => {
  test("a session this process never served is unknown, not idle (#741)", () => {
    const t = new SessionTurnRegistry();
    assert.deepEqual(t.attachView("home"), {
      known: false,
      active: false,
      outcome: null,
    });
    // The read must not invent a record: "known, idle" is exactly the claim
    // a restarted gateway cannot make, and a later attach would trust it.
    assert.equal(t.knows("home"), false);
    assert.deepEqual(t.attachView("home"), {
      known: false,
      active: false,
      outcome: null,
    });
  });

  test("a served session is known, and says so", () => {
    const t = new SessionTurnRegistry();
    t.begin("home");
    assert.equal(t.knows("home"), true);
    t.end("home");
    assert.deepEqual(t.attachView("home"), {
      known: true,
      active: false,
      outcome: null,
    });
  });

  test("an in-flight run reports turn_active and taps the stream to a reattached sink", () => {
    const t = new SessionTurnRegistry();
    t.begin("home");
    assert.deepEqual(t.attachView("home"), {
      known: true,
      active: true,
      outcome: null,
    });

    const frames: string[] = [];
    const unsubscribe = t.subscribe("home", (f) => frames.push(f));
    t.broadcast("home", '{"type":"stream"}');
    t.broadcast("web", '{"type":"stream"}'); // other session: not delivered
    assert.deepEqual(frames, ['{"type":"stream"}']);

    unsubscribe();
    t.broadcast("home", '{"type":"stream"}');
    assert.equal(frames.length, 1, "no delivery after unsubscribe");
  });

  test("a run that settles while its tab is attached carries no outcome", () => {
    const t = new SessionTurnRegistry();
    t.begin("home");
    // Terminal observed by the live tab, then the submit RPC settles.
    t.recordTerminal("home", "result", false);
    t.end("home");
    assert.deepEqual(t.attachView("home"), {
      known: true,
      active: false,
      outcome: null,
    });
  });

  test("a run that settles while detached carries the outcome to the next attach", () => {
    // The #651 core case: socket dropped mid-turn, the detached observer
    // saw the terminal. The next init must be authoritative so the
    // client's stale queryStartTime can be cleared without pressing Stop.
    const t = new SessionTurnRegistry();
    t.begin("web");
    t.recordTerminal("web", "error", true);
    t.end("web");
    assert.deepEqual(t.attachView("web"), {
      known: true,
      active: false,
      outcome: "error",
    });
    // Consumed by the read: exactly one attach learns the outcome.
    assert.deepEqual(t.attachView("web"), {
      known: true,
      active: false,
      outcome: null,
    });
  });

  test("a reconnect while the detached run is still live stays active and keeps streaming", () => {
    const t = new SessionTurnRegistry();
    t.begin("home"); // old connection's submit; its ws is gone

    const reattached: string[] = [];
    const unsubscribe = t.subscribe("home", (f) => reattached.push(f));
    assert.deepEqual(t.attachView("home"), {
      known: true,
      active: true,
      outcome: null,
    });

    t.broadcast("home", '{"frame":1}');
    t.recordTerminal("home", "result", true);
    t.end("home");
    t.broadcast("home", '{"frame":2}');

    assert.deepEqual(reattached, ['{"frame":1}']);
    assert.deepEqual(t.attachView("home"), {
      known: true,
      active: false,
      outcome: "result",
    });
    unsubscribe();
  });

  test("a new run supersedes an unreported detached outcome", () => {
    const t = new SessionTurnRegistry();
    t.begin("home");
    t.recordTerminal("home", "result", true);
    t.end("home");
    // Another tab submits before anyone re-attached: the stale outcome
    // must not leak into the next attach's view.
    t.begin("home");
    assert.deepEqual(t.attachView("home"), {
      known: true,
      active: true,
      outcome: null,
    });
  });

  test("the dispatch counter nests and stray end() calls cannot wedge it", () => {
    const t = new SessionTurnRegistry();
    t.end("home"); // stray: no-op
    assert.equal(t.attachView("home").active, false);

    // A compact rejected as "session busy" settles while the submit it
    // interrupted is still streaming — the counter outlives both.
    t.begin("home");
    t.begin("home");
    t.end("home");
    assert.equal(t.attachView("home").active, true);
    t.end("home");
    assert.equal(t.attachView("home").active, false);
  });

  test("stream taps are released when the dispatch set drains", () => {
    const t = new SessionTurnRegistry();
    t.begin("home");
    const frames: string[] = [];
    t.subscribe("home", (f) => frames.push(f));
    t.end("home");
    // A later run on the session must not leak into a tap that attached
    // for the previous one.
    t.begin("home");
    t.broadcast("home", '{"later":true}');
    t.end("home");
    assert.deepEqual(frames, []);
  });
});

describe("app.js reconnect reconcile (#651)", () => {
  const code = fs.readFileSync(appPath, "utf-8");
  const match = code.match(
    /function reconcileTurnAction\(serverActive, clientBusy, outcome\) \{[\s\S]*?\n\}/,
  );
  assert.ok(match, "reconcileTurnAction must exist in app.js");
  const reconcileTurnAction = new Function(
    `${match[0]}\nreturn reconcileTurnAction;`,
  )() as (
    serverActive: unknown,
    clientBusy: boolean,
    outcome?: unknown,
  ) => { busy: boolean; reset: boolean };

  test("a stale busy clears when the server reports no active turn", () => {
    // The bug: queryStartTime restored from memory kept the composer
    // disabled until Stop after a mid-turn reconnect.
    assert.deepEqual(reconcileTurnAction(false, true), {
      busy: false,
      reset: true,
    });
    assert.deepEqual(reconcileTurnAction(false, false), {
      busy: false,
      reset: false,
    });
  });

  test("a live server turn keeps or restores busy with no reset", () => {
    assert.deepEqual(reconcileTurnAction(true, true), {
      busy: true,
      reset: false,
    });
    assert.deepEqual(reconcileTurnAction(true, false), {
      busy: true,
      reset: false,
    });
  });

  test("an unreported outcome settles the turn even when active is still true", () => {
    // Adversarial review of #651: attachView can consume the recorded
    // outcome while the dispatch's finally has not drained yet — trusting
    // `turn_active` alone leaves the tab busy and deaf.
    assert.deepEqual(reconcileTurnAction(true, true, "result"), {
      busy: false,
      reset: true,
    });
    assert.deepEqual(reconcileTurnAction(true, false, "error"), {
      busy: false,
      reset: true,
    });
    // A live turn with no outcome still stays busy.
    assert.deepEqual(reconcileTurnAction(true, true, null), {
      busy: true,
      reset: false,
    });
  });

  test("an absent turn_active keeps the in-memory guess (legacy gateway)", () => {
    assert.deepEqual(reconcileTurnAction(undefined, true), {
      busy: true,
      reset: false,
    });
    assert.deepEqual(reconcileTurnAction(undefined, false), {
      busy: false,
      reset: false,
    });
  });

  test("handleTabInitMessage reconciles from turn_active on init", () => {
    assert.match(code, /reconcileTurnAction\(\s*msg\.data\.turn_active,/);
    assert.match(code, /msg\.data\.turn_outcome/);
  });
});

describe("server init payload and detached-observer wiring (#651)", () => {
  const code = fs.readFileSync(serverPath, "utf-8");

  test("the init reply carries the authoritative turn state", () => {
    assert.match(code, /turn_active: turnInit\.active/);
    assert.match(code, /turn_outcome: turnInit\.outcome/);
    assert.match(code, /resolveTurnInit\(\{/);
  });

  test("a turn is marked at dispatch and settled at the terminal event", () => {
    assert.match(code, /sessionTurns\.begin\(sharedSessionId\)/);
    assert.match(
      code,
      /recordTerminal\(\s*sharedSessionId,\s*terminal,\s*ws\.readyState !== WebSocket\.OPEN,?\s*\)/,
    );
    assert.match(code, /sessionTurns\.end\(sharedSessionId\)/);
  });

  test("ws close defers the IPC teardown while a turn is active", () => {
    const closeIdx = code.indexOf('ws.on("close"');
    assert.ok(closeIdx > 0);
    // The init-send comment block follows the close handler.
    const closeBody = code.slice(
      closeIdx,
      code.indexOf("Every handler is wired", closeIdx),
    );
    // No unconditional teardown on close; the deferred path caps it. The
    // gate is THIS connection's own dispatch counter (pendingTurns), not
    // the session-wide one — another tab's run is that tab's observer's
    // business, and a socket-less bystander must not arm a cap timer.
    assert.match(closeBody, /pendingTurns\.hasPending\(\)/);
    assert.doesNotMatch(closeBody, /sessionTurns\.hasActive/);
    assert.match(closeBody, /detachedCapTimer/);
    assert.match(code, /DETACHED_TURN_CAP_MS/);
    assert.match(code, /sessionTurns\.broadcast\(sharedSessionId, frame\)/);
  });
});
