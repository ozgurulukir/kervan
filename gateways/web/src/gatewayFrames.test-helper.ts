/**
 * The frames and vendor stubs `bootPage` feeds the real page (#736, #788).
 *
 * Split out of `bootPage.test-helper.ts`, which hit the file-length cap: what the
 * page needs in order to boot (this file) is not the same thing as the surface a
 * test drives it through (that one).
 */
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

/** Is this bundle one the page stubs rather than reads from disk? */
export const vendorBundle = (src: string): string | undefined => VENDOR[src];

export { initFrame, tailFrame, socketCwd };
