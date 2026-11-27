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
import { before, describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { JSDOM, VirtualConsole, type DOMWindow } from "jsdom";

const PUB = new URL("../public/", import.meta.url);
const read = (name: string) => fs.readFileSync(new URL(name, PUB), "utf8");

const KERVAN = "/home/aristo/Projects/kervan";
const HOME = "/home/aristo";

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

/** `connectTab` puts the tab's cwd on the socket URL; that is our routing key. */
const socketCwd = (url: string) => {
  const q = new URL(url).searchParams;
  if (q.get("session") === "home") return "__home__";
  return q.get("cwd") || "__default__";
};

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

type FakeWindow = DOMWindow & {
  WebSocket: unknown;
  openProject: (p: { cwd: string; description?: string }) => void;
  eval: (code: string) => unknown;
};

/** The page, booted with a socket that never touches the network. */
function boot(opts: { deliverTail: boolean }) {
  const sockets: { url: string; sent: string[]; deliver: () => void }[] = [];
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
    constructor(readonly url: string) {
      sockets.push({ url, sent: this.sent, deliver: () => this.deliver() });
      const cwd = socketCwd(url);
      setTimeout(() => {
        this.readyState = 1;
        this.onopen?.({});
        this.onmessage?.({ data: JSON.stringify(initFrame(cwd, 4)) });
      }, 1);
    }
    /** Answer this socket's `talkTail` — per socket, or the reply lands on another tab. */
    deliver() {
      if (opts.deliverTail)
        this.onmessage?.({ data: JSON.stringify(tailFrame(4)) });
    }
    send(raw: string) {
      const msg = JSON.parse(raw) as { method?: string; action?: string };
      this.sent.push(msg.method || msg.action || "?");
      if (msg.method === "talkTail") setTimeout(() => this.deliver(), 1);
      else if (msg.method === "session.tokens")
        setTimeout(
          () =>
            this.onmessage?.({
              data: JSON.stringify({
                type: "rpcResult",
                method: "session.tokens",
                data: { current_tokens: 1 },
              }),
            }),
          1,
        );
      else if (msg.method === "projectsList")
        setTimeout(
          () =>
            this.onmessage?.({
              data: JSON.stringify({
                type: "rpcResult",
                method: "projectsList",
                data: { projects: [] },
              }),
            }),
          1,
        );
    }
    close() {
      this.readyState = 3;
    }
  }

  // Every script inlined, so each is a CLASSIC script sharing one global lexical
  // scope — `window.eval` per file cannot reproduce that (its `const` bindings die
  // with the eval, which put the whole app in a TDZ).
  let html = read("index.html").replace(
    /<script src="([^"]+)"><\/script>/g,
    (_m, src: string) =>
      "<script>\n" + (VENDOR[src] ?? read(src)) + "\n</script>",
  );
  const vc = new VirtualConsole();
  const errors: string[] = [];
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
            { cwd: KERVAN, label: "kervan" },
            { cwd: HOME, label: "home" },
          ],
          active: KERVAN,
        }),
      );
    },
  }) as unknown as { window: FakeWindow };
  return { window: dom.window, sockets, errors };
}

const rows = (w: FakeWindow, cwd: string) =>
  w.eval(
    `tabs.get(${JSON.stringify(cwd)}).msgEl.querySelectorAll(".msg").length`,
  ) as number;

describe("history replay lands in the tab that asked (#736)", () => {
  let page: ReturnType<typeof boot>;

  before(async () => {
    page = boot({ deliverTail: true });
    await new Promise((r) => setTimeout(r, 400));
  });

  test("a restored background tab parks its tail instead of dropping it", () => {
    // The active tab renders its own replay…
    assert.ok(rows(page.window, KERVAN) > 0, "the active tab replayed");
    // …the background one cannot (every renderer targets the active transcript),
    // so the payload is parked for `activateTab`.
    assert.equal(
      rows(page.window, HOME),
      0,
      "the background tab renders nothing",
    );
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(HOME)}).state.pendingTail ? "parked" : "lost"`,
      ),
      "parked",
    );
  });

  test("selecting that tab in the sidebar writes the parked tail", async () => {
    page.window.eval(`openProject({ cwd: ${JSON.stringify(HOME)} })`);
    await new Promise((r) => setTimeout(r, 100));
    assert.ok(
      rows(page.window, HOME) > 0,
      "the transcript is not empty any more",
    );
    assert.equal(
      page.window.eval(
        `tabs.get(${JSON.stringify(HOME)}).state.pendingTail === null`,
      ),
      true,
      "the parked payload is consumed once, not replayed on every activation",
    );
  });

  test("nothing threw while booting the page", () => {
    assert.deepEqual(page.errors, []);
  });
});

describe("a tab whose reply never arrived asks on activation (#736)", () => {
  test("activation asks for the tail when the transcript is still empty", async () => {
    const page = boot({ deliverTail: false });
    await new Promise((r) => setTimeout(r, 400));
    // Every reply was withheld: the boot-time ask for the background tab is gone,
    // and no tail is parked. Selecting it must ask again rather than show nothing.
    const before = page.sockets
      .flatMap((s) => s.sent)
      .filter((m) => m === "talkTail");
    page.window.eval(`openProject({ cwd: ${JSON.stringify(HOME)} })`);
    await new Promise((r) => setTimeout(r, 100));
    const after = page.sockets
      .flatMap((s) => s.sent)
      .filter((m) => m === "talkTail");
    assert.ok(
      after.length > before.length,
      "activation asked for the missing tail",
    );
  });
});
