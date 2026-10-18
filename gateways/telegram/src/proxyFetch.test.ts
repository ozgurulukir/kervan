import assert from "node:assert/strict";
import * as net from "node:net";
import { describe, test } from "node:test";
import { ProxyAgent, Socks5ProxyAgent } from "undici";
import {
  buildProxyDispatcher,
  createProxiedFetch,
  describeProxy,
  isNoProxyExempt,
  ProxyConfigError,
  resolveProxyUrl,
  TELEGRAM_API_HOST,
} from "./proxyFetch.js";

describe("resolveProxyUrl", () => {
  test("explicit knob wins over the environment and NO_PROXY", () => {
    assert.equal(
      resolveProxyUrl("http://cfg:3128", {
        HTTPS_PROXY: "http://env:3128",
        NO_PROXY: "*",
      }),
      "http://cfg:3128",
    );
  });

  test("knob is trimmed; empty/blank knob counts as unset", () => {
    assert.equal(resolveProxyUrl(" http://cfg:3128 ", {}), "http://cfg:3128");
    assert.equal(
      resolveProxyUrl("   ", { HTTPS_PROXY: "http://env:3128" }),
      "http://env:3128",
    );
    assert.equal(resolveProxyUrl("", {}), null);
    assert.equal(resolveProxyUrl(null, {}), null);
    assert.equal(resolveProxyUrl(undefined, {}), null);
  });

  test("environment fallback: uppercase first, lowercase accepted", () => {
    assert.equal(
      resolveProxyUrl(null, { HTTPS_PROXY: "http://upper:3128" }),
      "http://upper:3128",
    );
    assert.equal(
      resolveProxyUrl(null, { https_proxy: "http://lower:3128" }),
      "http://lower:3128",
    );
    assert.equal(
      resolveProxyUrl(null, {
        HTTPS_PROXY: "http://upper:3128",
        https_proxy: "http://lower:3128",
      }),
      "http://upper:3128",
    );
    assert.equal(resolveProxyUrl(null, {}), null);
  });

  test("NO_PROXY exempts the Telegram API host from the env fallback", () => {
    const env = { HTTPS_PROXY: "http://env:3128" };
    assert.equal(resolveProxyUrl(null, { ...env, NO_PROXY: "*" }), null);
    assert.equal(
      resolveProxyUrl(null, { ...env, NO_PROXY: "api.telegram.org" }),
      null,
    );
    assert.equal(
      resolveProxyUrl(null, { ...env, NO_PROXY: "telegram.org" }),
      null,
    );
    assert.equal(
      resolveProxyUrl(null, { ...env, NO_PROXY: "example.org,telegram.org" }),
      null,
    );
    assert.equal(
      resolveProxyUrl(null, { ...env, no_proxy: "telegram.org" }),
      null,
    );
    // Unrelated NO_PROXY entries keep the proxy active.
    assert.equal(
      resolveProxyUrl(null, { ...env, NO_PROXY: "example.org" }),
      "http://env:3128",
    );
    assert.equal(
      resolveProxyUrl(null, { ...env, NO_PROXY: "" }),
      "http://env:3128",
    );
  });

  test("malformed proxy URLs throw an actionable, credential-free error", () => {
    for (const bad of [
      "not a proxy",
      "ftp://alice:hunter2@proxy.example:21",
      "socks4://127.0.0.1:1080",
      "http://",
    ]) {
      assert.throws(() => resolveProxyUrl(bad, {}), ProxyConfigError);
      try {
        resolveProxyUrl(bad, {});
        assert.fail(`expected throw for ${bad}`);
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        assert.match(msg, /supported proxy schemes/i);
        assert.match(msg, /telegram\.proxy/);
        assert.ok(!msg.includes("hunter2"), "must not echo credentials");
        assert.ok(!msg.includes("alice"), "must not echo credentials");
      }
    }
    // Malformed environment values fail the same way (never mis-route).
    assert.throws(
      () => resolveProxyUrl(null, { HTTPS_PROXY: "garbage" }),
      ProxyConfigError,
    );
  });
});

describe("isNoProxyExempt", () => {
  test("matches *, exact hosts, and dot-boundary suffixes only", () => {
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, "*"), true);
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, "api.telegram.org"), true);
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, "telegram.org"), true);
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, ".telegram.org"), true);
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, "API.Telegram.ORG"), true);
    assert.equal(
      isNoProxyExempt(TELEGRAM_API_HOST, "example.org, telegram.org"),
      true,
    );
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, "nottelegram.org"), false);
    assert.equal(
      isNoProxyExempt(TELEGRAM_API_HOST, "telegram.org.evil.com"),
      false,
    );
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, ""), false);
    assert.equal(isNoProxyExempt(TELEGRAM_API_HOST, undefined), false);
  });
});

describe("buildProxyDispatcher", () => {
  test("http/https proxy URLs build an HTTP CONNECT agent", () => {
    assert.ok(
      buildProxyDispatcher("http://127.0.0.1:3128") instanceof ProxyAgent,
    );
    assert.ok(
      buildProxyDispatcher("https://127.0.0.1:3128") instanceof ProxyAgent,
    );
  });

  test("socks5/socks5h/socks proxy URLs build the SOCKS5 agent", () => {
    assert.ok(
      buildProxyDispatcher("socks5://127.0.0.1:1080") instanceof
        Socks5ProxyAgent,
    );
    assert.ok(
      buildProxyDispatcher("socks5h://127.0.0.1:1080") instanceof
        Socks5ProxyAgent,
    );
    assert.ok(
      buildProxyDispatcher("socks://u:p@127.0.0.1:1080") instanceof
        Socks5ProxyAgent,
    );
  });

  test("unsupported schemes are rejected with the supported list", () => {
    assert.throws(
      () => buildProxyDispatcher("socks4://127.0.0.1:1080"),
      /scheme "socks4:" is not supported/,
    );
  });
});

describe("createProxiedFetch", () => {
  test("no proxy resolved → the untouched platform fetch (default unchanged)", () => {
    assert.equal(createProxiedFetch(null, {}), globalThis.fetch);
    assert.equal(createProxiedFetch(undefined, {}), globalThis.fetch);
    assert.equal(
      createProxiedFetch(null, { HTTPS_PROXY: "http://env:1", NO_PROXY: "*" }),
      globalThis.fetch,
    );
  });

  test("with a proxy → a distinct wrapper that rejects Request inputs", () => {
    const proxied = createProxiedFetch("http://127.0.0.1:3128", {});
    assert.notEqual(proxied, globalThis.fetch);
    assert.throws(
      () => proxied(new Request("https://api.telegram.org/x")),
      /string or URL/,
    );
  });

  test("proxied requests actually dial the proxy (HTTP CONNECT handshake)", async () => {
    const seen: Buffer[] = [];
    let clientSocket: net.Socket | undefined;
    const server = net.createServer((socket) => {
      clientSocket = socket;
      socket.once("data", (chunk: Buffer) => {
        seen.push(chunk);
        // Deliberately refuse the tunnel: the point is proving WHO was
        // contacted, not completing a round trip through a real proxy.
        socket.end("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
      });
    });
    const port = await new Promise<number>((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, "127.0.0.1", () => {
        const addr = server.address();
        if (addr && typeof addr === "object") resolve(addr.port);
        else reject(new Error("no port"));
      });
    });
    try {
      const proxied = createProxiedFetch(`http://127.0.0.1:${port}`, {});
      await assert.rejects(
        proxied("https://api.telegram.org/anything", {
          signal: AbortSignal.timeout(5000),
        }),
      );
    } finally {
      clientSocket?.destroy();
      await new Promise((resolve) => server.close(resolve));
    }
    assert.ok(
      seen[0].toString("utf8").startsWith("CONNECT api.telegram.org:443 "),
      `proxy must receive a CONNECT, got: ${seen[0].toString("utf8").split("\r")[0]}`,
    );
  });
});

describe("describeProxy", () => {
  test("logs scheme://host:port only — never credentials", () => {
    assert.equal(describeProxy(null, {}), "direct connection");
    assert.equal(describeProxy(undefined, {}), "direct connection");
    assert.equal(
      describeProxy("http://user:secret@proxy.example:3128", {}),
      "http://proxy.example:3128",
    );
    assert.equal(describeProxy("socks5h://p:1080", {}), "socks5h://p:1080");
    assert.equal(
      describeProxy(null, { HTTPS_PROXY: "http://env:3128" }),
      "http://env:3128",
    );
    assert.ok(
      !describeProxy("http://user:secret@p:3128", {}).includes("secret"),
    );
  });
});
