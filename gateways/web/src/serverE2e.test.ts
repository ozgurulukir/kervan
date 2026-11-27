import { describe, test, before, after } from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import zlib from "node:zlib";
import { WebSocketServer, WebSocket } from "ws";
import { createHttpHandler, createUpgradeHandler } from "./server.js";

const TOKEN = "e2e-test-token-0123456789abcdef";

function httpGet(
  port: number,
  reqPath: string,
  headers: Record<string, string> = {},
): Promise<{
  status: number;
  headers: http.IncomingHttpHeaders;
  body: Buffer;
}> {
  return new Promise((resolve, reject) => {
    const req = http.get(
      { host: "127.0.0.1", port, path: reqPath, headers },
      (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () =>
          resolve({
            status: res.statusCode ?? 0,
            headers: res.headers,
            body: Buffer.concat(chunks),
          }),
        );
      },
    );
    req.on("error", reject);
  });
}

describe("web gateway HTTP + WebSocket end-to-end", () => {
  let server: http.Server;
  let wss: WebSocketServer;
  let port: number;

  before(async () => {
    server = http.createServer(
      createHttpHandler(undefined, {
        expectedToken: TOKEN,
        boundHost: "127.0.0.1",
      }),
    );
    wss = new WebSocketServer({ noServer: true });
    server.on(
      "upgrade",
      createUpgradeHandler(wss, { host: "127.0.0.1", expectedToken: TOKEN }),
    );
    await new Promise<void>((resolve) => {
      server.listen(0, "127.0.0.1", () => {
        const addr = server.address();
        assert.ok(addr && typeof addr === "object");
        port = addr.port;
        resolve();
      });
    });
  });

  after(async () => {
    for (const client of wss.clients) {
      client.terminate();
    }
    await new Promise<void>((resolve) => wss.close(() => resolve()));
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });

  test("rejects unauthenticated requests to / and /api/auth", async () => {
    const rootRes = await httpGet(port, "/");
    assert.equal(rootRes.status, 401);

    const authRes = await httpGet(port, "/api/auth");
    assert.equal(authRes.status, 401);

    const validAuthRes = await httpGet(port, `/api/auth?token=${TOKEN}`);
    assert.equal(validAuthRes.status, 204);
  });

  test("serves / with HTML, ETag, and 304 Not Modified on matching If-None-Match", async () => {
    const first = await httpGet(port, `/?token=${TOKEN}`);
    assert.equal(first.status, 200);
    assert.match(first.headers["content-type"] ?? "", /text\/html/);
    assert.match(first.body.toString("utf-8"), /<!doctype html>/i);
    const etag = first.headers.etag;
    assert.ok(typeof etag === "string" && etag.length > 0, "ETag expected");

    const second = await httpGet(port, `/?token=${TOKEN}`, {
      "If-None-Match": etag,
    });
    assert.equal(second.status, 304);
    assert.equal(second.body.length, 0);
    assert.ok(
      Array.isArray(second.headers["set-cookie"]) &&
        second.headers["set-cookie"].length === 1,
      "a revalidating entry document must still set the session cookie",
    );
  });

  test("a plain navigation after the address-bar scrub is authenticated by the session cookie (#731)", async () => {
    const first = await httpGet(port, `/?token=${TOKEN}`);
    assert.equal(first.status, 200);
    const setCookie = first.headers["set-cookie"];
    assert.ok(
      Array.isArray(setCookie) && setCookie.length === 1,
      "the entry document must set exactly one session cookie",
    );
    const header = setCookie[0];
    assert.match(header, /^kervan_web_token=/);
    assert.match(header, /HttpOnly/);
    assert.match(header, /SameSite=Strict/);
    assert.match(header, /Path=\//);
    assert.doesNotMatch(
      header,
      /Secure|Max-Age|Expires/,
      "plain HTTP session cookie",
    );
    const cookie = header.split(";")[0];

    // F5, pull-to-refresh and tab restore are plain navigations: no query
    // token, no JS, only whatever the browser sends automatically.
    const reload = await httpGet(port, "/", { Cookie: cookie });
    assert.equal(reload.status, 200);
    assert.match(reload.body.toString("utf-8"), /<!doctype html>/i);

    const wrong = await httpGet(port, "/", {
      Cookie: "kervan_web_token=wrong-token",
    });
    assert.equal(wrong.status, 401);
    const absent = await httpGet(port, "/");
    assert.equal(absent.status, 401);
  });

  test("all three token-gated surfaces (/, /api/auth, WS upgrade) accept the session cookie (#733)", async () => {
    const first = await httpGet(port, `/?token=${TOKEN}`);
    const setCookie = first.headers["set-cookie"];
    assert.ok(Array.isArray(setCookie) && setCookie.length === 1);
    const cookie = setCookie[0].split(";")[0];

    const entry = await httpGet(port, "/", { Cookie: cookie });
    assert.equal(entry.status, 200, "entry accepts the session cookie");

    const probe = await httpGet(port, "/api/auth", { Cookie: cookie });
    assert.equal(probe.status, 204, "/api/auth accepts the session cookie");

    const ws = new WebSocket(`ws://127.0.0.1:${port}/`, {
      headers: { Cookie: cookie, Origin: `http://127.0.0.1:${port}` },
    });
    try {
      await new Promise<void>((resolve, reject) => {
        ws.once("open", () => resolve());
        ws.once("error", reject);
      });
      assert.equal(ws.readyState, WebSocket.OPEN);
    } finally {
      if (
        ws.readyState === WebSocket.OPEN ||
        ws.readyState === WebSocket.CONNECTING
      ) {
        await new Promise<void>((resolve) => {
          ws.once("close", () => resolve());
          ws.close();
        });
      }
    }
  });

  test("serves gzipped static assets when Accept-Encoding: gzip is sent", async () => {
    const res = await httpGet(port, "/app.js", {
      "Accept-Encoding": "gzip",
    });
    assert.equal(res.status, 200);
    assert.equal(res.headers["content-encoding"], "gzip");
    const inflated = zlib.gunzipSync(res.body).toString("utf-8");
    assert.ok(inflated.length > 0);
  });

  test("rejects WebSocket upgrade without a valid token", async () => {
    const status = await new Promise<number>((resolve, reject) => {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/`);
      ws.on("unexpected-response", (_req, res) => {
        res.resume();
        resolve(res.statusCode ?? 0);
      });
      ws.on("open", () => {
        ws.close();
        reject(new Error("WebSocket should not have opened without a token"));
      });
      ws.on("error", () => {
        // Expected after unexpected-response
      });
    });
    assert.equal(status, 401);
  });

  test("accepts WebSocket upgrade with a valid token and closes cleanly", async () => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/?token=${TOKEN}`);
    try {
      await new Promise<void>((resolve, reject) => {
        ws.once("open", () => resolve());
        ws.once("error", reject);
      });
      assert.equal(ws.readyState, WebSocket.OPEN);
    } finally {
      if (
        ws.readyState === WebSocket.OPEN ||
        ws.readyState === WebSocket.CONNECTING
      ) {
        await new Promise<void>((resolve) => {
          ws.once("close", () => resolve());
          ws.close();
        });
      }
    }
  });
});
