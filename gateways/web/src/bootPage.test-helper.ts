/**
 * The real page, booted in jsdom (#736, #739).
 *
 * The bug was invisible to every other kind of test in this repo: `talkTail`
 * replies were rendered only when the receiving tab was the ACTIVE one (every
 * renderer writes through the active transcript), so a restored background tab —
 * connected at boot by the #723 restore, its reply dropped on the floor — kept an
 * empty transcript forever, and selecting it in the sidebar only re-activated a
 * tab whose socket was already open, so no new `init` arrived. A reload while that
 * tab was active was the only way back.
 *
 * Every `<script src>` `index.html` declares is inlined in declaration order, so the
 * bundles share one classic-script scope exactly as the browser has them, and the
 * socket is a fake that never touches the network. Tests then read rows out of the
 * live page instead of matching source text — which is the only way #736 and #739
 * were ever going to be caught.
 */
import assert from "node:assert/strict";
import fs from "node:fs";
import { JSDOM, VirtualConsole, type DOMWindow } from "jsdom";
import {
  initFrame,
  socketCwd,
  tailFrame,
  vendorBundle,
} from "./gatewayFrames.test-helper.js";

const PUB = new URL("../public/", import.meta.url);
const read = (name: string) => fs.readFileSync(new URL(name, PUB), "utf8");

/** Two tabs, and deliberately not real directories: nothing here resolves a cwd. */
export const ALPHA = "/projects/alpha";
export const BETA = "/projects/beta";
/** The pinned home session (`openHome`): its tab key never appears in a project list. */
export const HOME = "__home__";

export type FakeWindow = DOMWindow & {
  openProject: (p: { cwd: string; description?: string }) => void;
  eval: (code: string) => unknown;
};

/**
 * Evaluate `expr` against the page's globals with `ctx` bound to a window slot.
 *
 * Values the test did not author (a cwd, a frame field) reach the snippet as
 * data through `window.__kervanEvalCtx`, never spliced into the source string:
 * `JSON.stringify` is not a sanitizer for code - a value carrying a quote or a
 * newline still ends the expression - so string->string escaping before an
 * `eval` is exactly what CodeQL reports as js/bad-code-sanitization.
 */
export function evalWith(
  page: { window: FakeWindow },
  ctx: Record<string, unknown>,
  expr: string,
): unknown {
  (page.window as unknown as { __kervanEvalCtx?: unknown }).__kervanEvalCtx =
    ctx;
  return page.window.eval(`((ctx) => (${expr}))(window.__kervanEvalCtx)`);
}

/**
 * The page, booted with sockets that never touch the network. `autoTail: false`
 * withholds every `talkTail` reply until the test asks for one, so a scenario can
 * put two requests in flight before either is answered. `without` drops a script
 * from the page entirely — the half-deploy that #739 is about.
 */
export function bootPage(opts: {
  autoTail?: boolean;
  without?: string[];
  /**
   * The `projectsList` reply the page boots with (#788). Defaults to none, which
   * is what most scenarios want; the sidebar tests need rows to click.
   */
  projects?: Array<{
    id: string;
    cwd: string;
    description?: string;
    exists?: boolean;
  }>;
}) {
  const sockets: {
    cwd: string;
    sent: string[];
    deliver: () => void;
    init: () => void;
    raw: (frame: unknown) => void;
    /** Close with an application code, as the gateway does after a refusal. */
    close: (code: number, reason?: string) => void;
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
    /** Pending handshake, cancelled by a close before it fires (a browser never
     * fires `onopen` after `close()`, and a phantom one would dispatch
     * `kervan:connected` and disarm a control that was just armed). */
    private handshake: ReturnType<typeof setTimeout> | null = null;
    constructor(readonly url: string) {
      const cwd = socketCwd(url);
      sockets.push({
        cwd,
        sent: this.sent,
        deliver: () => this.deliver(),
        init: () => this.deliverInit(),
        raw: (frame) => this.onmessage?.({ data: JSON.stringify(frame) }),
        close: (code: number, reason = "") => {
          if (this.handshake !== null) clearTimeout(this.handshake);
          this.handshake = null;
          this.readyState = FakeSocket.CLOSED;
          this.onclose?.({ code, reason });
        },
      });
      this.handshake = setTimeout(() => {
        this.handshake = null;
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
        reply({ projects: opts.projects ?? [] }, "projectsList");
    }
    close() {
      this.readyState = FakeSocket.CLOSED;
    }
  }

  // Every script inlined, so each is a CLASSIC script sharing one global lexical
  // scope — `window.eval` per file cannot reproduce that (its `const` bindings die
  // with the eval, which put the whole app in a TDZ).
  const without = new Set(opts.without ?? []);
  // The end tag is matched with `\s*>` on purpose: `</script >` is a legal
  // end tag, and a filter that cannot see it is the shape CodeQL reports as
  // js/bad-tag-filter.
  const html = read("index.html").replace(
    /<script\b[^>]*\bsrc="([^"]+)"[^>]*>\s*<\/script\s*>/gi,
    (_m, src: string) =>
      without.has(src)
        ? "<!-- " + src + " withheld: half-deploy (#739) -->"
        : "<script>\n" + (vendorBundle(src) ?? read(src)) + "\n</script>",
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
    /** Deliver any frame to this cwd's tab, as the gateway would on its socket. */
    deliver(cwd: string, frame: unknown) {
      const s = sockets.filter((s) => s.cwd === cwd).at(-1);
      assert.ok(s, `no socket for ${cwd}`);
      s.raw(frame);
    },
    /** The composer's text — one element for the whole page (#741). */
    composer() {
      return (
        window.document.getElementById("input") as HTMLTextAreaElement | null
      )?.value;
    },
    /** Type into that one composer. */
    type(text: string) {
      const el = window.document.getElementById("input") as HTMLTextAreaElement;
      el.value = text;
      el.dispatchEvent(new window.Event("input", { bubbles: true }));
    },
    /**
     * The gateway refusing this tab's newest socket with an application close
     * code — the #779 path, where the handshake already completed. `reason` is
     * the second half of the pair: `/quit` closes with a plain `1000` and only
     * the reason makes it a decision (#783).
     */
    drop(cwd: string, code: number, reason?: string) {
      const s = sockets.filter((s) => s.cwd === cwd).at(-1);
      assert.ok(s, `no socket for ${cwd}`);
      s.close(code, reason);
    },
    /** Deliver an inbound frame to this tab's newest socket (a gateway push). */
    inbound(cwd: string, frame: unknown) {
      const s = sockets.filter((s) => s.cwd === cwd).at(-1);
      assert.ok(s, `no socket for ${cwd}`);
      s.raw(frame);
    },
    /** How many sockets this tab has opened, ever: a retry is a new one. */
    socketCount(cwd: string) {
      return sockets.filter((s) => s.cwd === cwd).length;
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
export type Page = ReturnType<typeof bootPage>;

export const rows = (page: Page, cwd: string) =>
  page.window.eval(
    `tabs.get(${JSON.stringify(cwd)})?.msgEl.querySelectorAll(".msg").length ?? 0`,
  ) as number;

export const hasHistoryBlock = (page: Page, cwd: string) =>
  page.window.eval(
    `!!tabs.get(${JSON.stringify(cwd)})?.msgEl.textContent.includes("\u{1F4DC} History")`,
  ) as boolean;

/** Condition poll, so a busy machine slows the test instead of failing it. */
export async function waitFor(
  page: Page,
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
