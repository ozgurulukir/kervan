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
    // The replay cards (loop entries) and the inline block.
    assert.match(code, /const tn = toolLabel\(t\);/);
    assert.match(code, /esc\(m\.tools\.map\(toolLabel\)\.join\(", "\)\)/);
    // The bug: joining raw tail tools stringified every object entry.
    assert.doesNotMatch(code, /m\.tools\.join\(/);
  });
});

describe("historyTailAction (#662: no history dump on reconnect)", () => {
  const historyTailAction = new Function(
    `${extract("historyTailAction")}\nreturn historyTailAction;`,
  )() as (purpose: unknown, containerEmpty: boolean) => string;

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

describe("app.js talkTail wiring (#662)", () => {
  test("the tail is fetched only when the tab's own container is empty", () => {
    // #736 hoisted the #662 guard into one helper, so the init that finds an empty
    // transcript and the activation that finds one still empty cannot drift apart.
    const helper = functionBody("askForTail");
    assert.match(helper, /msgCount > 0/);
    assert.match(helper, /tab\.msgEl\.querySelector\("\.msg"\)/);
    // Both call sites go through it rather than spelling the RPC twice.
    assert.match(functionBody("handleTabInitMessage"), /askForTail\(tab/);
    assert.match(functionBody("activateTab"), /askForTail\(tab/);
    // The unconditional refetch is gone.
    assert.doesNotMatch(code, /if \(s\.msgCount > 0\)\n\s*tab\.ws\.send/);
  });

  test("the request's purpose rides on the request, not on one shared flag", () => {
    // A single "pending" boolean cannot describe two in-flight asks: the second
    // reply would read as explicit and append a 📜 History block over the replay.
    const dispatch = functionBody("handleTabRpcResult");
    assert.match(dispatch, /s\.tailQueue\.shift\(\)/);
    assert.match(functionBody("askForTail"), /s\.tailQueue\.push\(/);
    assert.doesNotMatch(code, /autoTailPending/);
    assert.match(dispatch, /handleTabTalkTail\(msg, tab, purpose\)/);
  });

  test("history this tab already has is not recorded as history it dropped", () => {
    const dispatch = functionBody("handleTabRpcResult");
    // `tailFetchedFor` gates the activation ask, so it may only advance when the
    // reply actually rendered (or was parked) — never on a duplicate drop.
    assert.match(
      dispatch,
      /if \(handleTabTalkTail\([^)]*\) !== "drop"\)\s*s\.tailFetchedFor = s\.msgCount;/,
    );
  });

  test("the tail handler decides through historyTailAction", () => {
    const tail = functionBody("handleTabTalkTail");
    assert.match(tail, /const action = historyTailAction\(/);
    assert.match(tail, /if \(action === "drop"\) return "drop";/);
  });

  test("explicit history entry points still request the tail", () => {
    // /history slash command.
    assert.match(
      code,
      /if \(t === "\/history"\) \{\s*w\.send\(\s*JSON\.stringify\(\{\s*action: "rpc",\s*method: "talkTail",/,
    );
    // History panel button and its Load control (extracted to panels.js, #726).
    const panelsCode = fs.readFileSync(
      new URL("../public/panels.js", import.meta.url),
      "utf8",
    );
    assert.match(panelsCode, /panelRpc\("talkTail", \{ count: 50 \}\);/);
    assert.match(panelsCode, /panelRpc\("talkTail", \{ count: c \}\);/);
  });
});
