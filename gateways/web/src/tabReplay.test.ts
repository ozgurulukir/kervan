/**
 * History replay into the tab that asked for it (#736).
 *
 * The bug was invisible to every other kind of test in this repo: `talkTail`
 * replies were rendered only when the receiving tab was the ACTIVE one (every
 * renderer writes through the active transcript), so a restored background tab —
 * connected at boot by the #723 restore, its reply dropped on the floor — kept an
 * empty transcript forever, and selecting it in the sidebar only re-activated a
 * tab whose socket was already open, so no new `init` arrived. A reload while that
 * tab was active was the only way back.
 *
 * So this boots the real page in jsdom with the real scripts, in the order
 * `index.html` declares them, and answers the socket with captured frames. Nothing
 * here is a source assertion: the transcript either has rows or it does not.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { JSDOM, VirtualConsole, type DOMWindow } from "jsdom";

const PUB = new URL("../public/", import.meta.url);
const read = (name: string) => fs.readFileSync(new URL(name, PUB), "utf8");

/** Two tabs, and deliberately not real directories: nothing here resolves a cwd. */
const ALPHA = "/projects/alpha";
const BETA = "/projects/beta";

/** Vendor bundles are not what this test is about; three tiny stubs are enough. */
const VENDOR: Record<string, string> = {
  "vendor/marked.min.js":
    "window.marked={parse:(t)=>String(t),setOptions(){},use(){},Renderer:class{}};",
  "vendor/highlight.min.js":
    "window.hljs={highlightAll(){},highlight(){return{value:''}},getLanguage(){return false}};",
  "vendor/purify.min.js":
    "window.DOMPurify={sanitize:(h)=>String(h),addHook(){},setConfig(){}};",
};

/** The frames a real gateway sends: an `init` with a message count, then a tail. */
const initFrame = (cwd: string, count: number) => ({
  type: "init",
  data: {
    session_id: "sess-web",
    resumed: false,
    message_count: count,
    turn_active: false,
    client_id: 1,
    model: "test-model",
    capabilities: { permissions: true, streaming: true, tools: true },
  },
  cwd,
  daemon: { pid: 1 },
});

const tailFrame = (n: number) => ({
  type: "rpcResult",
  method: "talkTail",
  data: {
    count: n,
    total: n,
    messages: Array.from({ length: n }, (_, i) => ({
      role: i % 2 === 0 ? "user" : "assistant",
      text: "message " + i,
    })),
  },
});

/** `connectTab` puts the tab's cwd on the socket URL; that is our routing key. */
const socketCwd = (url: string) => {
  const q = new URL(url).searchParams;
  if (q.get("session") === "home") return "__home__";
  return q.get("cwd") || "__default__";
};

type FakeWindow = DOMWindow & {
  openProject: (p: { cwd: string; description?: string }) => void;
  eval: (code: string) => unknown;
};

/**
 * The page, booted with sockets that never touch the network. `autoTail: false`
 * withholds every `talkTail` reply until the test asks for one, so a scenario can
 * put two requests in flight before either is answered.
 */
function boot(opts: { autoTail: boolean }) {
  const sockets: {
    cwd: string;
    sent: string[];
    deliver: () => void;
    init: () => void;
  }[] = [];
  class FakeSocket {
    static readonly CONNECTING = 0;
    static readonly OPEN = 1;
    static readonly CLOSING = 2;
    static readonly CLOSED = 3;
    readyState = 0;
    onopen: ((e: unknown) => void) | null = null;
    onmessage: ((e: { data: string }) => void) | null = null;
    onclose: ((e: unknown) => void) | null = null;
    onerror: ((e: unknown) => void) | null = null;
    readonly sent: string[] = [];
    /** Answer this socket's `talkTail` — per socket, or the reply lands on another tab. */
    deliver() {
      this.onmessage?.({ data: JSON.stringify(tailFrame(4)) });
    }
    deliverInit() {
      this.onmessage?.({
        data: JSON.stringify(initFrame(socketCwd(this.url), 4)),
      });
    }
    constructor(readonly url: string) {
      const cwd = socketCwd(url);
      sockets.push({
        cwd,
        sent: this.sent,
        deliver: () => this.deliver(),
        init: () => this.deliverInit(),
      });
      setTimeout(() => {
        this.readyState = FakeSocket.OPEN;
        this.onopen?.({});
        this.onmessage?.({ data: JSON.stringify(initFrame(cwd, 4)) });
      }, 1);
    }
    send(raw: string) {
      const msg = JSON.parse(raw) as { method?: string; action?: string };
      this.sent.push(msg.method || msg.action || "?");
      const reply = (data: unknown, method: string) =>
        setTimeout(
          () =>
            this.onmessage?.({
              data: JSON.stringify({ type: "rpcResult", method, data }),
            }),
          1,
        );
      if (msg.method === "talkTail") {
        if (opts.autoTail) setTimeout(() => this.deliver(), 1);
      } else if (msg.method === "session.tokens")
        reply({ current_tokens: 1 }, "session.tokens");
      else if (msg.method === "projectsList")
        reply({ projects: [] }, "projectsList");
    }
    close() {
      this.readyState = FakeSocket.CLOSED;
    }
  }

  // Every script inlined, so each is a CLASSIC script sharing one global lexical
  // scope — `window.eval` per file cannot reproduce that (its `const` bindings die
  // with the eval, which put the whole app in a TDZ).
  const html = read("index.html").replace(
    /<script src="([^"]+)"><\/script>/g,
    (_m, src: string) =>
      "<script>\n" + (VENDOR[src] ?? read(src)) + "\n</script>",
  );
  const errors: string[] = [];
  const vc = new VirtualConsole();
  vc.on("jsdomError", (e) => errors.push(e.message));
  const dom = new JSDOM(html, {
    url: "http://127.0.0.1:8080/",
    runScripts: "dangerously",
    pretendToBeVisual: true,
    virtualConsole: vc,
    beforeParse(window) {
      window.WebSocket = FakeSocket as unknown as typeof WebSocket;
      window.fetch = async () => ({ status: 204, ok: true }) as Response;
      window.prompt = () => "";
      window.matchMedia = (() => ({
        matches: false,
        addEventListener() {},
        removeEventListener() {},
      })) as unknown as typeof window.matchMedia;
      window.scrollTo = () => {};
      // #723 persists the open tab list; seed the two tabs a reload would restore.
      window.localStorage.setItem(
        "kervan-tabs",
        JSON.stringify({
          tabs: [
            { cwd: ALPHA, label: "alpha" },
            { cwd: BETA, label: "beta" },
          ],
          active: ALPHA,
        }),
      );
    },
  });
  const window = dom.window as FakeWindow;
  return {
    window,
    errors,
    /** Deliver a `talkTail` reply to whichever socket the cwd's tab opened. */
    tail(cwd: string) {
      const s = sockets.filter((s) => s.cwd === cwd).at(-1);
      assert.ok(s, `no socket for ${cwd}`);
      s.deliver();
    },
    /** Reconnect: a fresh `init` on the same socket (what a resubscribe looks like). */
    reconnect(cwd: string) {
      const s = sockets.filter((s) => s.cwd === cwd).at(-1);
      assert.ok(s, `no socket for ${cwd}`);
      s.init();
    },
    /** Slice of the transcript frames sent on this tab's socket. */
    asks(cwd: string) {
      return sockets
        .filter((s) => s.cwd === cwd)
        .flatMap((s) => s.sent)
        .filter((m) => m === "talkTail");
    },
    close: () => dom.window.close(),
  };
}

/** Rows in a tab's own transcript (not the active one — that is the whole point). */
const rows = (page: { window: FakeWindow }, cwd: string) =>
  page.window.eval(
    `tabs.get(${JSON.stringify(cwd)})?.msgEl.querySelectorAll(".msg").length ?? 0`,
  ) as number;

const hasHistoryBlock = (page: { window: FakeWindow }, cwd: string) =>
  page.window.eval(
    `!!tabs.get(${JSON.stringify(cwd)})?.msgEl.textContent.includes("\u{1F4DC} History")`,
  ) as boolean;

/** Condition poll, so a busy machine slows the test instead of failing it. */
async function waitFor(
  page: { window: FakeWindow },
  what: string,
  pred: () => boolean,
  ms = 4000,
) {
  const deadline = Date.now() + ms;
  while (!pred()) {
    if (Date.now() > deadline) assert.fail(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 10));
  }
}

describe("history replay lands in the tab that asked (#736)", () => {
  const page = boot({ autoTail: true });
  after(() => page.close());

  test("a restored background tab parks its tail instead of dropping it", async () => {
    await waitFor(page, "the active tab's replay", () => rows(page, ALPHA) > 0);
    // …the background one cannot render (every renderer targets the active
    // transcript), so the payload is parked for `activateTab`.
    assert.equal(rows(page, BETA), 0, "the background tab renders nothing");
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).state.pendingTail ? "parked" : "lost"`,
      ),
      "parked",
    );
  });

  test("selecting that tab in the sidebar writes the parked tail", async () => {
    page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
    await waitFor(
      page,
      "the parked tail to be written",
      () => rows(page, BETA) > 0,
    );
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(BETA)}).state.pendingTail === null`,
      ),
      true,
      "the parked payload is consumed",
    );
  });

  test("coming back to the tab does not replay it again", async () => {
    const landed = rows(page, BETA);
    const asks = page.asks(BETA).length;
    page.window.eval(`openProject({ cwd: ${JSON.stringify(ALPHA)} })`);
    page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(rows(page, BETA), landed, "the transcript did not grow");
    assert.equal(
      page.asks(BETA).length,
      asks,
      "and no second request was sent",
    );
  });

  test("nothing threw while booting the page", () => {
    assert.deepEqual(page.errors, []);
  });
});

describe("a tab whose reply never arrived asks on activation (#736)", () => {
  test("activation asks for the tail, and twin replies render it once", async () => {
    const page = boot({ autoTail: false });
    try {
      // Both inits processed (`msgCount` comes from the frame), and no tail replied.
      await waitFor(
        page,
        "two restored tabs to see their init",
        () =>
          page.window.eval(
            `tabs.size === 2 && tabs.get(${JSON.stringify(ALPHA)}).state.msgCount === 4`,
          ) === true,
      );
      const askedAtBoot = page.asks(BETA).length;
      assert.ok(askedAtBoot > 0, "the restored tab asked for its tail at boot");
      // No reply ever came, so nothing is parked. Selecting it must ask again…
      page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
      assert.ok(
        page.asks(BETA).length > askedAtBoot,
        "activation asked for the missing tail",
      );
      // …and two requests are now in flight, the second reply must not be mistaken
      // for an explicit `/history` and appended as a second copy of the same rows.
      page.tail(BETA);
      const landed = rows(page, BETA);
      assert.ok(landed > 0, "the first reply landed");
      page.tail(BETA);
      assert.equal(
        rows(page, BETA),
        landed,
        "the duplicate reply rendered nothing",
      );
      assert.equal(hasHistoryBlock(page, BETA), false, "and no History block");
      assert.deepEqual(page.errors, []);
    } finally {
      page.close();
    }
  });

  test("a fresh init voids the asks the previous connection never answered", async () => {
    const page = boot({ autoTail: false });
    try {
      await waitFor(
        page,
        "two restored tabs to see their init",
        () =>
          page.window.eval(
            `tabs.get(${JSON.stringify(ALPHA)}).state.msgCount === 4`,
          ) === true,
      );
      // Two unanswered asks: the init's and the one activation added.
      page.window.eval(`openProject({ cwd: ${JSON.stringify(BETA)} })`);
      const queued = () =>
        page.window.eval(
          `tabs.get(${JSON.stringify(BETA)}).state.tailQueue.length`,
        ) as number;
      assert.equal(queued(), 2, "both asks are outstanding");

      // The socket resubscribes: the old requests are gone with it, so only the new
      // init's ask remains. A survivor would make the NEXT reply - an explicit
      // /history - look `auto`, and an `auto` reply into a populated tab is dropped.
      page.reconnect(BETA);
      assert.equal(queued(), 1, "the reconnect dropped the orphaned purposes");

      page.tail(BETA);
      const landed = rows(page, BETA);
      assert.ok(landed > 0, "the post-reconnect reply replayed");
      // With the queue drained, the next reply is an explicit one: it appends the
      // inline block as its own row, on top of the replayed messages.
      page.tail(BETA);
      assert.equal(rows(page, BETA), landed + 1, "one block row was appended");
      assert.equal(
        page.window.eval(
          `tabs.get(${JSON.stringify(BETA)}).msgEl.textContent.includes("\u{1F4DC} History (4/4)")`,
        ),
        true,
        "and it is the History block for this tail",
      );
      assert.deepEqual(page.errors, []);
    } finally {
      page.close();
    }
  });
});
