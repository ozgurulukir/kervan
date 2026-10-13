// Unit tests for gateways/web/public/stream-ux.js (stream UX shortlist
// items 1-3 support logic). The file is a browser classic script, so we
// evaluate the exact shipped bytes with a stub `window` and exercise
// the pure functions: scroll proximity, rAF coalescing scheduler, and
// the fence-aware markdown settle splitter.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PUB = join(__dirname, "..", "public");

async function loadStreamUX() {
  const src = await readFile(join(PUB, "stream-ux.js"), "utf8");
  const fakeWindow: Record<string, unknown> = {};

  new Function("window", src)(fakeWindow);
  return fakeWindow.StreamUX as Record<string, any>;
}

function makeEl(scrollHeight: number, scrollTop: number, clientHeight: number) {
  return { scrollHeight, scrollTop, clientHeight };
}

test("bottomGap / isNearBottom proximity math (item 1)", async () => {
  const SU = await loadStreamUX();
  const T = SU.STREAM_STICK_THRESHOLD_PX;
  assert.equal(typeof T, "number");

  // Gap 0 → at bottom. Gap 96 → exactly at the default threshold.
  // Gap 97 → one px past it. Fixtures are realistic geometry:
  // gap = scrollHeight - scrollTop - clientHeight.
  assert.equal(SU.bottomGap(makeEl(1000, 500, 500)), 0);
  assert.equal(SU.bottomGap(makeEl(1096, 0, 1000)), 96);
  assert.equal(SU.isNearBottom(makeEl(1096, 0, 1000)), true);
  assert.equal(SU.isNearBottom(makeEl(1097, 0, 1000)), false);
  // Realistic chat container: 600px viewport, 4000px content.
  assert.equal(SU.bottomGap(makeEl(4000, 3304, 600)), 96);
  assert.equal(SU.isNearBottom(makeEl(4000, 3305, 600)), true);
  assert.equal(SU.isNearBottom(makeEl(1000, 0, 100)), false);
  // Custom threshold.
  assert.equal(SU.isNearBottom(makeEl(1000, 500, 100), 401), true);
  assert.equal(SU.isNearBottom(makeEl(1000, 500, 100), 400), true);
  assert.equal(SU.isNearBottom(makeEl(1000, 500, 100), 399), false);
  // Degenerate / missing element counts as near (auto-scroll safe).
  assert.equal(SU.isNearBottom(null), true);
  assert.equal(SU.isNearBottom(makeEl(0, 0, 0)), true);
});

test("createRenderScheduler coalesces to one frame, latest run wins (item 2)", async () => {
  const SU = await loadStreamUX();
  const frames: Array<() => void> = [];
  const schedule = (cb: () => void) => frames.push(cb);
  let runs = 0;
  const sched = SU.createRenderScheduler(schedule);

  assert.equal(sched.pending, false);
  sched.request(() => runs++);
  sched.request(() => runs++);
  sched.request(() => (runs += 10)); // same frame → replaced, latest wins
  assert.equal(sched.pending, true);
  assert.equal(frames.length, 1, "only ONE frame scheduled");
  frames.shift()!();
  assert.equal(runs, 10, "exactly one run executed (the latest)");
  assert.equal(sched.pending, false);

  // Next request after a completed frame schedules a new frame.
  sched.request(() => (runs += 100));
  assert.equal(frames.length, 1);
  frames.shift()!();
  assert.equal(runs, 110);
});

test("flush() runs pending work synchronously exactly once (item 2 guarantee)", async () => {
  const SU = await loadStreamUX();
  const frames: Array<() => void> = [];
  let runs = 0;
  const sched = SU.createRenderScheduler((cb: () => void) => frames.push(cb));

  assert.equal(sched.flush(), false, "flush with nothing pending is a no-op");
  sched.request(() => runs++);
  assert.equal(sched.flush(), true, "flush runs pending work");
  assert.equal(runs, 1);
  assert.equal(sched.flush(), false, "second flush does not re-run");
  // The already-queued frame becomes a no-op after flush.
  assert.equal(frames.length, 1);
  frames.shift()!();
  assert.equal(runs, 1, "frame callback after flush must not double-render");

  // cancel() drops pending work. The already-queued frame callback was
  // handed to the host scheduler and cannot be retracted — the guarantee
  // is that it becomes a NO-OP (never a double render).
  sched.request(() => (runs += 5));
  sched.cancel();
  assert.equal(frames.length, 1, "host still holds the queued frame callback");
  assert.equal(
    sched.flush(),
    false,
    "cancel drops pending work → flush is a no-op",
  );
  frames.shift()!();
  assert.equal(runs, 1, "queued frame after cancel must not double-render");
});

test("findSettleIndex: plain prose settles at paragraph boundaries", async () => {
  const SU = await loadStreamUX();
  assert.equal(
    SU.findSettleIndex("hello"),
    0,
    "no blank line → nothing settled",
  );
  assert.equal(SU.findSettleIndex("para1\n\npara2"), "para1\n\n".length);
  assert.equal(SU.findSettleIndex("a\n\nb\n\nc"), "a\n\nb\n\n".length);
  assert.equal(
    SU.findSettleIndex("done\n\n"),
    6,
    "trailing blank line closes the paragraph → settle all (len 6)",
  );
  assert.equal(
    SU.findSettleIndex("done\n"),
    0,
    "single trailing newline is a soft break — paragraph stays open",
  );
  assert.equal(SU.findSettleIndex(""), 0);
});

test("findSettleIndex: never settles inside an open code fence", async () => {
  const SU = await loadStreamUX();
  // Blank line inside the fence must not settle; blank line after the
  // closing fence does.
  const t1 = "```js\nx = 1;\n\ny = 2;\n```\n\nafter";
  assert.equal(SU.findSettleIndex(t1), t1.indexOf("after"));
  // Unclosed fence at EOF: everything from the fence open is tail.
  const t2 = "intro\n\n```python\nprint(1);\n\nmore";
  assert.equal(SU.findSettleIndex(t2), "intro\n\n".length);
  // Fence is the very first thing.
  assert.equal(SU.findSettleIndex("```js\na\n"), 0);
  // Indented (up to 3 spaces) fences still count; 4-space does not.
  const t3 = "  ```\nx\n\ny";
  assert.equal(SU.findSettleIndex(t3), 0);
  const t4 = "code\n\n    indented, not a fence\n\nmore";
  assert.equal(
    SU.findSettleIndex(t4),
    "code\n\n    indented, not a fence\n\n".length,
  );
  // Tilde fences.
  const t5 = "~~~\na\n\nb\n~~~\n\ntail";
  assert.equal(SU.findSettleIndex(t5), t5.indexOf("tail"));
  // S2: a closing fence with trailing text does NOT close (CommonMark —
  // only whitespace may follow the marker). A lax check would settle past
  // it and split-parse the still-open block.
  const t6 = "```js\nx\n``` trailing\n\nafter";
  assert.equal(
    SU.findSettleIndex(t6),
    0,
    "``` trailing must not close the fence",
  );
});

test("streaming settle contract: settled slice always contains the previous tail (P0-2 precondition)", async () => {
  const SU = await loadStreamUX();
  // Simulate a chunked stream: at every settle boundary the newly settled
  // slice [prevSettled, newSettled) must cover ALL text the tail div held
  // (prevSettled..text.length) — that is exactly what makes removing the
  // orphaned .stream-tail div safe (no text lost, none duplicated).
  const chunks = [
    "# Title\n\nIntro para",
    " more\n\n```js\ncode",
    "(x);\n```\n\nDone.\n",
  ];
  let text = "";
  let prevSettled = 0;
  let tailLength = 0;
  for (const c of chunks) {
    text += c;
    const settled = SU.findSettleIndex(text);
    if (settled > prevSettled) {
      const segSlice = text.slice(prevSettled, settled);
      assert.ok(
        segSlice.startsWith(text.slice(prevSettled, prevSettled + tailLength)),
        "settled slice must start with exactly the text the old tail displayed",
      );
      assert.equal(segSlice.length, settled - prevSettled);
      tailLength = 0;
      prevSettled = settled;
    }
    tailLength = text.length - prevSettled; // current tail content
    assert.ok(SU.findSettleIndex(text) <= text.length);
  }
});

test("integration guards: wiring exists in shipped files", async () => {
  const [app, html, css] = await Promise.all([
    readFile(join(PUB, "app.js"), "utf8"),
    readFile(join(PUB, "index.html"), "utf8"),
    readFile(join(PUB, "style.css"), "utf8"),
  ]);
  assert.ok(app.includes("StreamUX"), "app.js must consume StreamUX");
  assert.ok(app.includes("requestStreamRender"), "chunks must be coalesced");
  assert.ok(
    app.includes("flushStreamSegment"),
    "result must flush final render",
  );
  assert.ok(
    !/case "assistant_chunk":[\s\S]{0,600}?if \(isActive\(\)\) renderAssistantText\(\)/.test(
      app,
    ),
    "assistant_chunk must not render synchronously per chunk",
  );
  // P0-1: the per-frame render must create the text segment itself.
  assert.ok(
    /function renderAssistantStreaming\(\)[\s\S]{0,400}?ensureTextSegment\(\)/.test(
      app,
    ),
    "first frame must ensureTextSegment() (P0-1)",
  );
  assert.ok(
    !/function renderAssistantStreaming\(\)[\s\S]{0,200}?!s\._currentTextEl/.test(
      app,
    ),
    "renderAssistantStreaming must not gate on _currentTextEl (P0-1)",
  );
  // P0-2: settle must remove the orphaned tail div.
  assert.ok(
    /orphanTail\?\.remove\(\)/.test(app),
    "settle boundary must remove the orphaned .stream-tail (P0-2)",
  );
  // P1-4: flush must key on text, not on _streamCache.
  assert.ok(
    /function flushStreamSegment\(\)[\s\S]{0,480}?if \(s\.currentText\) renderAssistantText\(\)/.test(
      app,
    ),
    "flush must render whenever currentText is non-empty (P1-4)",
  );
  // I1: the tool_use text reset must invalidate the settle cache — a
  // background tab skips flushStreamSegment, so a surviving cache would
  // keep settledIdx pointing into the pre-tool text.
  assert.ok(
    /case "tool_use":[\s\S]{0,300}?s\.currentText = "";[\s\S]{0,400}?s\._streamCache = null;/.test(
      app,
    ),
    "tool_use must reset _streamCache with currentText (I1)",
  );
  // I1 (defensive): a cache whose settledIdx is past the text end must be
  // rebuilt, covering any other reset path.
  assert.ok(
    /text\.length < cache\.settledIdx/.test(app),
    "stream render must rebuild a cache left over from a reset turn (I1)",
  );
  // I2: stick scrolling must be instant (scroll-behavior:smooth on the
  // container would otherwise animate and break the proximity check).
  // stickScroll is the single instant-scroll helper; both the endStick
  // post-mutation path and the streaming render's step 4 must use it.
  assert.ok(
    /function stickScroll\(el\) \{[\s\S]{0,120}?behavior: "instant"/.test(app),
    "stickScroll must scroll instantly (I2)",
  );
  assert.ok(
    /function endStick\(stick\) \{[\s\S]{0,140}?stickScroll\(el\)/.test(app) &&
      /stickScroll\(msgEl\)/.test(app),
    "endStick and the streaming render must both go through stickScroll (I2)",
  );
  // I2: pill updates are gated while a programmatic smooth scroll settles,
  // so the just-clicked pill cannot flicker back mid-animation.
  assert.ok(
    /function onMsgScroll\(\) \{[\s\S]{0,120}?pillSettleTimer/.test(app),
    "scroll-driven pill updates must respect the settle suppression (I2)",
  );
  // S1: hljs is wired through the marked renderer API (the legacy
  // `highlight` setOptions key is dead since marked v5) and the live tail
  // renders plain.
  assert.ok(
    /marked\.use\(\{ renderer: \{ code: renderCodeBlock \} \}\)/.test(app) &&
      app.includes("streamTailPlainRender"),
    "code highlighting must go through the v15 renderer with a plain tail path (S1)",
  );
  assert.ok(html.includes('src="stream-ux.js"'), "stream-ux.js must be loaded");
  assert.ok(html.includes('id="jump-latest"'), "pill element must exist");
  assert.ok(css.includes("streamCaretBlink"), "caret blink CSS must exist");
  assert.ok(css.includes("thinkingPulse"), "thinking pulse CSS must exist");
  assert.ok(
    css.includes("prefers-reduced-motion"),
    "reduced-motion must be respected",
  );
});
