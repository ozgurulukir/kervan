import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import * as vm from "node:vm";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { isRpcMethodAllowed } from "./rpcAllowlist.js";
import { sanitizeRpcParams } from "./rpcParams.js";

const publicDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../public",
);

function loadLivePanel() {
  const rpcCalls: Array<{ method: string; params: unknown; owner: string }> =
    [];
  const panelBody = { innerHTML: "" };
  const btnLive: { onclick: (() => void) | null } = { onclick: null };
  let tabHandler: ((tab: { cwd: string }, msg: unknown) => void) | null = null;
  const opened: { title: string; content?: string } = { title: "" };
  const titleEl = { textContent: "" };

  const esc = (v: unknown) =>
    String(v ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const sandbox = {
    window: {} as {
      KervanLivePanel?: {
        create(deps: Record<string, unknown>): { render(data: unknown): void };
      };
    },
    setTimeout: () => 0,
    clearTimeout: () => {},
  };
  vm.createContext(sandbox);
  vm.runInContext(
    fs.readFileSync(path.join(publicDir, "livePanel.js"), "utf8"),
    sandbox,
    { filename: "livePanel.js" },
  );

  const api = sandbox.window.KervanLivePanel!.create({
    $: (id: string) =>
      id === "btn-live" ? btnLive : id === "panel-title" ? titleEl : null,
    esc,
    openPanel: (title: string, content?: string) => {
      opened.title = title;
      opened.content = content;
      titleEl.textContent = title;
    },
    panelOverlay: { classList: { contains: () => false } },
    panelBody,
    panelRpc: (method: string, params: unknown, owner: string) => {
      rpcCalls.push({ method, params, owner });
    },
    getActiveTab: () => "/ws/a",
    getHandleTabMessage: () => tabHandler,
    setHandleTabMessage: (fn: (tab: { cwd: string }, msg: unknown) => void) => {
      tabHandler = fn;
    },
  });

  return {
    api,
    btnLive,
    panelBody,
    rpcCalls,
    titleEl,
    getOpenedTitle: () => opened.title,
    getOpenedContent: () => opened.content,
    dispatchTabMsg: (msg: unknown) => tabHandler?.({ cwd: "/ws/a" }, msg),
  };
}

describe("web gateway Live sessions panel (#804)", () => {
  test("renders multi-session snapshot with busy/stalled state and tokens/cost", () => {
    const h = loadLivePanel();
    h.btnLive.onclick?.();
    assert.match(h.getOpenedTitle(), /Live Sessions/);
    assert.match(h.getOpenedContent() ?? "", /Loading live sessions/);
    assert.equal(h.rpcCalls.length, 1);
    assert.equal(h.rpcCalls[0].method, "sessionsList");
    assert.equal(h.rpcCalls[0].owner, "live");
    assert.equal(
      Object.keys(h.rpcCalls[0].params as Record<string, unknown>).length,
      0,
    );

    h.dispatchTabMsg({
      type: "rpcResult",
      method: "sessionsList",
      data: {
        uptime_s: 180,
        live_sessions: 2,
        attached_clients: 3,
        stalled_sessions: 1,
        process: {
          rss_bytes: 50 * 1024 * 1024,
          cpu_secs: 4.2,
          open_fds: 18,
          threads: 5,
        },
        sessions: [
          {
            session_id: "home",
            kind: "home",
            cwd: "/ws/home",
            model: "claude-sonnet",
            attached_clients: 2,
            turn_busy: true,
            turn_stalled: false,
            current_tool: "Bash",
            current_tool_elapsed_ms: 42_000,
            last_active_at: "2026-12-01T10:00:00Z",
            tokens_in: 800,
            tokens_out: 200,
            cost_usd: 0.0125,
          },
          {
            session_id: "proj-web",
            kind: "web",
            cwd: "/ws/a",
            model: "gpt-4o",
            attached_clients: 1,
            turn_busy: true,
            turn_stalled: true,
            last_active_at: "2026-12-01T09:50:00Z",
            tokens_in: 100,
            tokens_out: 50,
            cost_usd: 0.001,
          },
        ],
      },
    });

    assert.match(h.panelBody.innerHTML, /home/);
    assert.match(h.panelBody.innerHTML, /Busy/);
    assert.match(h.panelBody.innerHTML, /1000 tok · \$0\.0125/);
    assert.match(h.panelBody.innerHTML, /busy · Bash · 42s/);
    assert.match(h.panelBody.innerHTML, /proj-web/);
    assert.match(h.panelBody.innerHTML, /STALLED/);
    assert.match(h.panelBody.innerHTML, /RSS 50\.0 MiB/);
    assert.ok(!h.panelBody.innerHTML.includes("<button"));

    // A late sessionsList reply after switching modals does not clobber another panel.
    h.titleEl.textContent = "⏰ Cron Jobs";
    const before = h.panelBody.innerHTML;
    h.dispatchTabMsg({
      type: "rpcResult",
      method: "sessionsList",
      data: { live_sessions: 99, sessions: [] },
    });
    assert.equal(h.panelBody.innerHTML, before);
  });

  test("refuses unknown RPC methods and strips extraneous parameters from sessionsList", () => {
    assert.equal(isRpcMethodAllowed("sessionsList"), true);
    assert.equal(isRpcMethodAllowed("shutdown"), false);
    assert.equal(isRpcMethodAllowed("abort"), false);
    const sanitized = sanitizeRpcParams("sessionsList", {
      secret: "sk-leaked",
      cwd: "/etc/passwd",
    });
    assert.equal(sanitized.ok, true);
    assert.equal(sanitized.ok && sanitized.params, undefined);
  });
});
