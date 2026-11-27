import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

// #662: `public/app.js` is a plain browser script, so its pure helpers are
// pulled out of the source and evaluated here — the same pattern
// sessionTurns.test.ts uses for reconcileTurnAction (#651). Tests run from the
// workspace dir (npm test -w kervan-web) or the repo root.
const appPath = fs.existsSync(path.resolve("gateways/web/public/app.js"))
  ? path.resolve("gateways/web/public/app.js")
  : path.resolve("public/app.js");
const code = fs.readFileSync(appPath, "utf-8");

// #737 moved the replay machinery into `public/tabHistory.js`, a browser IIFE that
// hangs itself off `window`. Running it with a stand-in `window` lets these tests
// call the API instead of matching its source.
const modulePath = fs.existsSync(
  path.resolve("gateways/web/public/tabHistory.js"),
)
  ? path.resolve("gateways/web/public/tabHistory.js")
  : path.resolve("public/tabHistory.js");
const moduleCode = fs.readFileSync(modulePath, "utf-8");

function loadTabHistory() {
  const window: {
    KervanTabHistory?: { create: (d: object) => Record<string, any> };
  } = {};
  new Function("window", moduleCode)(window);
  assert.ok(window.KervanTabHistory, "tabHistory.js must register itself");
  const noop = () => {};
  return window.KervanTabHistory.create({
    getActiveMsgEl: noop,
    addUserMessage: noop,
    addSystemMessage: noop,
    ensureAssistantMessage: noop,
    ensureTextSegment: noop,
    renderAssistantText: noop,
    esc: (t: string) => t,
    toolLabel: (t: string) => t,
  });
}

function extract(name: string): string {
  const match = code.match(
    new RegExp(`function ${name}\\([^)]*\\) \\{[\\s\\S]*?\\n\\}`),
  );
  assert.ok(match, `${name} must exist in app.js`);
  return match[0];
}

describe("toolLabel (#662: [object Object] in history renders)", () => {
  const toolLabel = new Function(
    `${extract("toolLabel")}\nreturn toolLabel;`,
  )() as (t: unknown) => string;

  test("an object-shaped tool renders its name", () => {
    assert.equal(toolLabel({ name: "Bash", detail: "ls" }), "Bash");
    assert.equal(toolLabel({ name: "FileEdit" }), "FileEdit");
  });

  test("a string tool renders itself", () => {
    assert.equal(toolLabel("Bash"), "Bash");
    assert.equal(toolLabel(""), "");
  });

  test("an object without a name falls back to ?", () => {
    assert.equal(toolLabel({}), "?");
    assert.equal(toolLabel({ detail: "orphan" }), "?");
    assert.equal(toolLabel({ name: "" }), "?");
    assert.equal(toolLabel(null), "?");
    assert.equal(toolLabel(undefined), "?");
  });

  test("no tool label can ever stringify to [object Object]", () => {
    const shapes: unknown[] = [
      { name: "Bash", detail: "cargo test" },
      { detail: "cargo test" },
      {},
      [],
      null,
      undefined,
      "Bash",
      0,
      false,
    ];
    const labels = shapes.map(toolLabel);
    for (const label of labels) assert.notEqual(label, "[object Object]");
    assert.deepEqual(labels, [
      "Bash",
      "?",
      "?",
      "?",
      "?",
      "?",
      "Bash",
      "?",
      "?",
    ]);
  });

  test("both history render paths go through the helper", () => {
    // The replay cards (loop entries) and the inline block, both in tabHistory.js.
    assert.match(moduleCode, /const tn = toolLabel\(t\);/);
    assert.match(moduleCode, /esc\(m\.tools\.map\(toolLabel\)\.join\(", "\)\)/);
    // The bug: joining raw tail tools stringified every object entry.
    assert.doesNotMatch(moduleCode, /m\.tools\.join\(/);
  });
});

describe("historyTailAction (#662: no history dump on reconnect)", () => {
  const { historyTailAction } = loadTabHistory() as {
    historyTailAction: (purpose: unknown, containerEmpty: boolean) => string;
  };

  test("the init-time auto-fetch replays only an empty transcript", () => {
    assert.equal(historyTailAction("auto", true), "replay");
  });

  test("the init-time auto-fetch is dropped when the chat is populated", () => {
    // The bug: a tab that survived a socket drop appended the whole tail as a
    // "📜 History (n/m)" block into the live conversation.
    assert.equal(historyTailAction("auto", false), "drop");
  });

  test("explicit /history and the History panel keep the inline block", () => {
    assert.equal(historyTailAction("explicit", false), "inline");
    // An empty container still restores the conversation from the tail.
    assert.equal(historyTailAction("explicit", true), "replay");
  });

  test("an untagged reply is treated as explicit, never dropped", () => {
    assert.equal(historyTailAction(undefined, false), "inline");
    assert.equal(historyTailAction(null, true), "replay");
  });
});

/** One function's source, bounded by the next top-level `function` (never `-1`). */
function functionBody(name: string) {
  const start = code.indexOf(`function ${name}(`);
  assert.ok(start >= 0, `app.js has no function ${name}()`);
  const next = code.indexOf("\nfunction ", start + 1);
  const body = code.slice(start, next < 0 ? code.length : next);
  assert.ok(body.startsWith(`function ${name}(`), `sliced ${name} correctly`);
  assert.ok(body.includes("\n}"), `${name}() has a body`);
  return body;
}

/** One function's source inside `tabHistory.js`, same bounding rule as `functionBody`. */
function moduleBody(name: string) {
  const start = moduleCode.indexOf(`function ${name}(`);
  assert.ok(start >= 0, `tabHistory.js has no function ${name}()`);
  const next = moduleCode.indexOf("\n    function ", start + 1);
  const body = moduleCode.slice(start, next < 0 ? moduleCode.length : next);
  assert.ok(body.includes("\n    }"), `${name}() has a body`);
  return body;
}

/** A tab whose transcript holds nothing and whose socket is open. */
function fakeTab(
  overrides: { rows?: number; msgCount?: number; open?: boolean } = {},
) {
  const sent: string[] = [];
  return {
    sent,
    tab: {
      state: {
        msgCount: overrides.msgCount ?? 12,
        tailQueue: [] as string[],
      },
      msgEl: {
        querySelector: () => (overrides.rows ? { rows: overrides.rows } : null),
      },
      ws: {
        readyState: overrides.open === false ? 0 : 1,
        send: (raw: string) => sent.push(raw),
      },
    },
  };
}

describe("tabHistory module (#737)", () => {
  const { askForTail, forgetTailRequest } = loadTabHistory() as {
    askForTail: (tab: unknown, purpose: string) => boolean;
    forgetTailRequest: (tab: unknown, msg: object) => void;
  };

  test("asks only for a tab that has history it cannot show yet", () => {
    const empty = fakeTab();
    assert.equal(askForTail(empty.tab, "auto"), true);
    assert.equal(empty.sent.length, 1);
    // A transcript with rows in it must never be re-dumped (#662).
    assert.equal(askForTail(fakeTab({ rows: 3 }).tab, "auto"), false);
    // Nothing to ask for yet: `init` has not reported a message count.
    assert.equal(askForTail(fakeTab({ msgCount: 0 }).tab, "auto"), false);
    // A closed socket has no one to ask.
    assert.equal(askForTail(fakeTab({ open: false }).tab, "auto"), false);
  });

  test("the purpose is queued with the request it belongs to", () => {
    const { tab } = fakeTab();
    askForTail(tab, "auto");
    askForTail(tab, "auto");
    assert.deepEqual(tab.state.tailQueue, ["auto", "auto"]);
  });

  test("a request whose reply lands elsewhere retires exactly one purpose", () => {
    const { tab } = fakeTab();
    tab.state.tailQueue.push("auto", "explicit");
    forgetTailRequest(tab, { method: "talkTail" });
    assert.deepEqual(tab.state.tailQueue, ["explicit"]);
    // Any other method must not consume a tail's purpose.
    forgetTailRequest(tab, { method: "session.tokens" });
    assert.deepEqual(tab.state.tailQueue, ["explicit"]);
  });
});

describe("app.js talkTail wiring (#662)", () => {
  test("both automatic asks go through the module's helper", () => {
    // #736 added the second caller: the init that finds an empty transcript and the
    // activation that finds one still empty share one guard, so they cannot drift.
    assert.match(
      functionBody("handleTabInitMessage"),
      /tabHistory\.askForTail\(tab/,
    );
    assert.match(functionBody("activateTab"), /tabHistory\.askForTail\(tab/);
    // The unconditional refetch is gone.
    assert.doesNotMatch(code, /if \(s\.msgCount > 0\)\n\s*tab\.ws\.send/);
  });

  test("a reply is classified by the request it answers", () => {
    const dispatch = functionBody("handleTabRpcResult");
    assert.match(dispatch, /s\.tailQueue\.shift\(\)/);
    assert.doesNotMatch(code + moduleCode, /autoTailPending/);
    assert.match(
      dispatch,
      /tabHistory\.handleTabTalkTail\(msg, tab, purpose\)/,
    );
  });

  test("a new socket voids the requests the old one was carrying", () => {
    // Otherwise an orphan purpose makes the next reply - an explicit /history -
    // look `auto`, and an `auto` reply into a populated container is dropped.
    const init = functionBody("handleTabInitMessage");
    const reset = init.indexOf("s.tailQueue.length = 0");
    const ask = init.indexOf("tabHistory.askForTail(tab");
    assert.ok(reset > 0, "init must clear the queue");
    assert.ok(
      ask > reset,
      "and clear it before it queues this connection's ask",
    );
    // …and a reply read elsewhere retires its own request at both interception
    // points, so no orphan is left behind there either.
    const errorGuard = code.slice(
      0,
      code.indexOf("handleTabMessage(tab, msg);"),
    );
    assert.match(errorGuard, /forgetTailRequest\(tab, msg\);\s*showRpcError/);
    // The panel retires its own "panel" purpose, so an older in-flight "auto"
    // ask keeps its reply purpose (#765).
    assert.match(code, /retireTailRequest\(tab, "panel"\);\s*return;/);
  });

  test("the renderer decides through historyTailAction and honours `drop`", () => {
    const tail = moduleBody("handleTabTalkTail");
    assert.match(tail, /const action = historyTailAction\(/);
    assert.match(tail, /if \(action === "drop"\) return "drop";/);
    assert.match(tail, /return "replay";/);
    assert.match(tail, /return "inline";/);
  });

  test("history this tab already has is not recorded as history it dropped", () => {
    const dispatch = functionBody("handleTabRpcResult");
    // `tailFetchedFor` gates the activation ask, so it may only advance when the
    // reply actually rendered - never on a duplicate drop or an empty tail.
    assert.match(
      dispatch,
      /const action = tabHistory\.handleTabTalkTail\(msg, tab, purpose\);/,
    );
    assert.match(
      dispatch,
      /if \(action === "replay" \|\| action === "inline"\)\s*s\.tailFetchedFor = s\.msgCount;/,
    );
  });

  test("every explicit history entry point records its purpose", () => {
    // #765: an unrecorded purpose makes the next reply consume someone else's
    // queue entry and dump an inline History block into the transcript.
    assert.match(
      code,
      /if \(t === "\/history"\) \{\s*tabHistory\.requestTail\(tabs\.get\(activeTab\), "explicit", 100\)/,
    );
    // History panel button and its Load control (extracted to panels.js, #726).
    const panelsCode = fs.readFileSync(
      new URL("../public/panels.js", import.meta.url),
      "utf8",
    );
    assert.match(panelsCode, /panelTail\(50\);/);
    assert.match(panelsCode, /panelTail\(c\);/);
  });
});

describe("explicit talkTail purposes (#765)", () => {
  test("requestTail always queues a purpose, even for a populated transcript", () => {
    const { requestTail } = loadTabHistory();
    const { tab, sent } = fakeTab({ rows: 3 });
    assert.equal(requestTail(tab, "explicit", 100), true);
    assert.deepEqual(tab.state.tailQueue, ["explicit"]);
    assert.equal(JSON.parse(sent[0]).method, "talkTail");
    assert.equal(JSON.parse(sent[0]).params.count, 100);
  });

  test("a panel reply retires its own purpose, not an older auto ask", () => {
    const { requestTail, retireTailRequest } = loadTabHistory();
    const { tab } = fakeTab();
    requestTail(tab, "auto", 100);
    requestTail(tab, "panel", 50);
    retireTailRequest(tab, "panel");
    assert.deepEqual(tab.state.tailQueue, ["auto"]);
  });

  test("askForTail still refuses to re-fetch a populated transcript", () => {
    const { askForTail } = loadTabHistory();
    const { tab } = fakeTab({ rows: 1 });
    assert.equal(askForTail(tab, "auto"), false);
    assert.deepEqual(tab.state.tailQueue, []);
  });
});
