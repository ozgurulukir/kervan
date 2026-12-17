import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createHttpHandler } from "./server.js";
import { createUpgradeHandler } from "./wsUpgrade.js";
import {
  createAuthGate,
  createSessionCredential,
  verifySessionCredential,
} from "./authSession.js";
import { createAuthThrottle } from "./authThrottle.js";
import {
  readSessionCookie,
  SESSION_COOKIE_MAX_AGE_SECONDS,
} from "./sessionCookie.js";

// Negative probes in these legacy tests are independent: the throttle's
// cross-surface schedule is asserted separately below.
const noBackoffGate = (token: string) =>
  createAuthGate(token, {
    throttle: createAuthThrottle({ baseDelayMs: 0, maxDelayMs: 0 }),
  });

describe("server startup logging security", () => {
  test("server.ts does not log plain text Auth Token", () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const upgradePath = path.join(path.dirname(serverPath), "wsUpgrade.ts");
    const code =
      fs.readFileSync(serverPath, "utf-8") +
      "\n" +
      fs.readFileSync(upgradePath, "utf-8");

    // Ensure raw Auth Token line is not logged
    assert.equal(
      code.includes("Auth Token:"),
      false,
      "server.ts must not output plain text Auth Token to stdout logs",
    );
  });

  test("rpc passthrough is allowlist-gated (behavioral) and static responses carry security headers (#675)", async () => {
    const { handleRpcAction } = await import("./wsDispatch.js");
    const { handleSlashCommand } = await import("./commands.js");
    const sent: string[] = [];
    const ipcCalls: Array<{ method: string; params: unknown }> = [];
    const fakeWs = {
      readyState: 1,
      send(data: string) {
        sent.push(data);
      },
      close() {},
    };
    const fakeIpc = {
      async request<T>(method: string, params?: unknown): Promise<T> {
        ipcCalls.push({ method, params });
        return { ok: true } as T;
      },
    };

    // (a) Non-allowlisted RPC method is rejected before any ipc.request call
    await handleRpcAction({
      method: "memoryDelete",
      params: { id: "1" },
      ipc: fakeIpc,
      ws: fakeWs as never,
      warn: () => {},
    });
    assert.equal(ipcCalls.length, 0);
    assert.match(sent[0], /Unsupported rpc method/);

    // (b) Allowlisted RPC method is forwarded
    await handleRpcAction({
      method: "talkTail",
      params: { count: 5 },
      ipc: fakeIpc,
      ws: fakeWs as never,
      warn: () => {},
    });
    assert.equal(ipcCalls.length, 1);
    assert.equal(ipcCalls[0].method, "talkTail");

    // (c) Submit with a slash command is intercepted pre-LLM without calling submitMessage
    await handleSlashCommand({
      prompt: "/nonexistent_cmd",
      ipc: fakeIpc as never,
      ws: fakeWs as never,
    });
    assert.equal(ipcCalls.length, 1);
    assert.ok(sent.some((s) => s.includes("Unknown command")));

    // Static responses must carry the security header set.
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const upgradePath = path.join(path.dirname(serverPath), "wsUpgrade.ts");
    const code =
      fs.readFileSync(serverPath, "utf-8") +
      "\n" +
      fs.readFileSync(upgradePath, "utf-8");
    assert.match(code, /securityResponseHeaders\(\)/);
  });
});

describe("startup log redaction (#555)", () => {
  const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
    ? path.resolve("gateways/web/src/server.ts")
    : path.resolve("src/server.ts");

  test("the startup banner omits the token from every token source", async () => {
    const { startupLogLines } = await import("./server.js");
    const sources: Array<[string, string]> = [
      ["KERVAN_WEB_TOKEN", "env-token-abcdef0123456789"],
      ["cfg.web.token", "config-token-0123456789abcdef"],
      ["generated hex", "9f8e7d6c5b4a39281706f5e4d3c2b1a0"],
    ];
    for (const [label, token] of sources) {
      const output = startupLogLines(
        "0.0.0.0",
        8080,
        token,
        "/work",
        42,
        "/public",
      ).join("\n");
      assert.equal(output.includes(token), false, label);
      assert.match(
        output,
        /http:\/\/localhost:8080\/\?token=\[REDACTED\]/,
        label,
      );
      assert.match(output, /Address: localhost:8080/, label);
    }
  });

  test("the operator-facing address survives the logger's redaction", async () => {
    const { startupLogLines } = await import("./server.js");
    const { redactSensitiveText } = await import("kervan-ipc/logger");
    const logged = startupLogLines(
      "0.0.0.0",
      8080,
      "secret-token-abcdef",
      "/work",
      42,
      "/public",
    )
      .map(redactSensitiveText)
      .join("\n");
    assert.match(logged, /Address: localhost:8080/);
    assert.equal(logged.includes("secret-token-abcdef"), false);
  });

  test("no logger call interpolates the expected token", () => {
    const upgradePath = path.join(path.dirname(serverPath), "wsUpgrade.ts");
    const code =
      fs.readFileSync(serverPath, "utf-8") +
      "\n" +
      fs.readFileSync(upgradePath, "utf-8");
    assert.doesNotMatch(code, /logger\.\w+\([^)]*expectedToken/);
    // The upgrade-path redaction stays in place alongside the banner fix.
    assert.match(code, /\$1token=\[REDACTED\]/);
  });

  test("a refused submit is named, not flattened into a gateway error", () => {
    // The daemon permits one submitter per session (`session busy`, -32001). Until
    // this frame existed the client could not tell a refusal from a slow model, and
    // kept a composer it had disabled for a turn that would never stream — so the
    // submit call gets its own catch, and the generic one stays generic.
    const code = fs.readFileSync(serverPath, "utf-8");
    const submitAt = code.indexOf('"submitMessage"');
    assert.ok(submitAt > 0);
    // Both anchors checked: an unguarded end (`indexOf` → -1) widens the block to
    // the rest of the file, where any catch would satisfy the assertions below.
    const endAt = code.indexOf('case "abort":', submitAt);
    assert.ok(endAt > submitAt, "the submit block is bounded");
    const block = code.slice(submitAt, endAt);
    // The submit call has its own catch, and it names the refusal. Prettier owns
    // the line breaks here; the ORDER is what matters — the frame goes out first,
    // the watch is armed after it, and only a busy refusal arms one at all.
    assert.match(
      block,
      /catch \(err\) \{\s*rejectSubmit\(ws, err\);\s*if \(isBusyRefusal\(err\)\)\s*turnStops\.add\(watchBusySettle\(ipc, ws\)\);/,
    );
    // …via one helper, so the frame's shape is asserted where it lives.
    const helperAt = code.indexOf("function rejectSubmit(");
    assert.ok(helperAt > 0);
    const helper = code.slice(helperAt, code.indexOf("\n}\n", helperAt));
    assert.match(helper, /type: "submitRejected"/);
    // The daemon's own error text stays off the wire, like the generic handler's:
    // the frame carries what happened, not the provider string that would also end
    // up in the operator's markdown export.
    assert.doesNotMatch(
      helper,
      /message: err instanceof Error|\bdetail\b\s*\|\|/,
    );
    // Fixed literals, chosen off the daemon's CODE: appending its text would ride
    // into the transcript and the markdown export, and matching on prose alone
    // breaks the day upstream rewords the refusal. The classification rides out
    // as `busy` — the client must not have to re-derive it from a string (#741).
    assert.match(helper, /^ {2}const busy = isBusyRefusal\(err\);$/m);
    assert.match(helper, /^ {4}busy,$/m);
    assert.match(helper, /"Another turn is already running in this session"/);
    // …and a submit that never reached the daemon is not called a refusal.
    assert.match(helper, /"The gateway could not reach the daemon/);
    assert.match(helper, /"The submit was refused by the daemon"/);
    // Nothing from the daemon's own text rides out: every branch is a literal, and
    // `detail` is only ever tested, never rendered.
    assert.doesNotMatch(helper, /\$\{detail\}/);
    assert.doesNotMatch(helper, /" \+ detail|detail \+ "/);
    // …on the socket that submitted, so exactly one tab hears it.
    assert.match(helper, /if \(ws\.readyState !== WebSocket\.OPEN\) return;/);
    // The frame that CLEARED refusal has a producer on this same socket, inside the
    // submit block: `submitDone` is what un-busies the tab when the daemon's answer
    // is "closed stream, no terminal event", and a client handler with no sender is
    // dead code wearing a test.
    assert.match(
      block,
      /ws\.send\(JSON\.stringify\(\{ type: "submitDone", data: result \}\)\);/,
    );
  });

  test("the message handler sends a fixed error instead of daemon detail", () => {
    const code = fs.readFileSync(serverPath, "utf-8");
    assert.match(code, /message: "Internal error; see gateway log\."/);
    assert.doesNotMatch(
      code,
      /ws\.send\(JSON\.stringify\(\{ type: "error", message: err\.message \}\)\)/,
    );
  });
});

describe("assistant markdown sanitization", () => {
  test("app.js never assigns raw marked.parse output to innerHTML", () => {
    // Mutation guard for the XSS fix: every marked.parse call site must go
    // through renderMarkdown (marked → DOMPurify), and no sink may receive
    // the raw parse output. Reverting renderMarkdown to bare marked.parse
    // (or adding a new unsanitized sink) must fail here.
    const appPath = fs.existsSync(path.resolve("gateways/web/public/app.js"))
      ? path.resolve("gateways/web/public/app.js")
      : path.resolve("public/app.js");
    const code = fs.readFileSync(appPath, "utf-8");

    assert.doesNotMatch(code, /innerHTML\s*=\s*marked\.parse\(/);
    const parseCalls = code.match(/marked\.parse\(/g) ?? [];
    assert.ok(parseCalls.length > 0, "marked.parse call sites expected");
    // Every marked.parse occurrence lives inside renderMarkdown's body.
    const renderStart = code.indexOf("function renderMarkdown(");
    assert.ok(renderStart >= 0, "renderMarkdown wrapper must exist");
    const renderEnd = code.indexOf("\nfunction ", renderStart + 1);
    const renderBody =
      renderEnd === -1
        ? code.slice(renderStart)
        : code.slice(renderStart, renderEnd);
    for (const match of code.matchAll(/marked\.parse\(/g)) {
      const at = match.index ?? 0;
      assert.ok(
        at >= renderStart && at < renderStart + renderBody.length,
        "marked.parse call outside renderMarkdown at offset " + at,
      );
    }
    assert.match(code, /DOMPurify\.sanitize\(/);
  });
});

describe("web server helpers", () => {
  test("isValidToken performs constant-time equality check", async () => {
    const { isValidToken } = await import("./server.js");
    assert.equal(isValidToken("secret-123", "secret-123"), true);
    assert.equal(isValidToken("secret-124", "secret-123"), false);
    assert.equal(isValidToken("short", "secret-123"), false);
    assert.equal(isValidToken("", "secret-123"), false);
    assert.equal(isValidToken(null, "secret-123"), false);
    assert.equal(isValidToken(undefined, "secret-123"), false);
  });

  test("createHttpHandler enforces GET, decodes pathname, and rejects malformed URLs", async () => {
    const { createHttpHandler } = await import("./server.js");
    const served: string[] = [];
    const handler = createHttpHandler(async (_res, urlPath) => {
      served.push(urlPath);
    });

    const makeRes = () => {
      const state = {
        status: 0,
        headers: {} as Record<string, unknown>,
        body: "",
      };
      const res = {
        writeHead(status: number, headers: Record<string, unknown>) {
          state.status = status;
          state.headers = headers;
        },
        end(chunk?: string) {
          state.body = chunk ?? "";
        },
      } as unknown as import("http").ServerResponse;
      return { res, state };
    };

    const postRes = makeRes();
    handler({ method: "POST", url: "/" } as any, postRes.res);
    assert.equal(postRes.state.status, 405);

    const badRes = makeRes();
    handler({ method: "GET", url: "/%E0%A4%A" } as any, badRes.res);
    assert.equal(badRes.state.status, 400);

    const okRes = makeRes();
    handler({ method: "GET", url: "/index.html?token=abc" } as any, okRes.res);
    assert.deepEqual(served, ["/index.html"]);
  });
});

describe("entry-page token gate (#468 finding 2)", () => {
  const opts = {
    expectedToken: "sekrit",
    boundHost: "127.0.0.1",
    authGate: noBackoffGate("sekrit"),
  };

  function makeHandler(served: string[]) {
    return createHttpHandler(async (_res, urlPath) => {
      served.push(urlPath);
    }, opts);
  }

  const makeRes = () => {
    const state = {
      status: 0,
      headers: {} as Record<string, unknown>,
      body: "",
    };
    const res = {
      writeHead(status: number, headers: Record<string, unknown>) {
        state.status = status;
        state.headers = headers;
      },
      end(chunk?: string) {
        state.body = chunk ?? "";
      },
    } as unknown as import("http").ServerResponse;
    return { res, state };
  };

  const req = (url: string) =>
    ({
      method: "GET",
      url,
      headers: { host: "localhost:8080" },
      socket: { remoteAddress: "127.0.0.1" },
    }) as any;

  test("the entry document requires the token (query param)", async () => {
    const served: string[] = [];
    const handler = makeHandler(served);

    const noToken = makeRes();
    handler(req("/"), noToken.res);
    assert.equal(noToken.state.status, 401);
    assert.deepEqual(served, []);

    const badToken = makeRes();
    handler(req("/?token=wrong"), badToken.res);
    assert.equal(badToken.state.status, 401);

    const goodToken = makeRes();
    handler(req("/?token=sekrit"), goodToken.res);
    assert.equal(goodToken.state.status, 0); // passed through to serve()
    assert.deepEqual(served, ["/"]);
  });

  test("index.html is token-gated the same as /", async () => {
    const served: string[] = [];
    const handler = makeHandler(served);
    const res = makeRes();
    handler(req("/index.html"), res.res);
    assert.equal(res.state.status, 401);
    const ok = makeRes();
    handler(req("/index.html?token=sekrit"), ok.res);
    assert.deepEqual(served, ["/index.html"]);
  });

  test("trailing-slash and encoded variants of the entry document stay gated", async () => {
    // These pathnames skip a raw string compare against "/index.html" but
    // resolve onto the same file in serveStatic (path.join collapses the
    // trailing separator / dot segment), so each must hit the token gate.
    const variants = [
      "/index.html/",
      "/index.html//",
      "/index.html%2f",
      "/index.html%2F",
      "/index.html%2f%2e",
    ];
    for (const p of variants) {
      const served: string[] = [];
      const handler = makeHandler(served);
      const res = makeRes();
      handler(req(p), res.res);
      assert.equal(res.state.status, 401, `${p} must be 401 without token`);
      assert.deepEqual(served, [], `${p} must not reach serve`);

      const ok = makeRes();
      handler(req(p + "?token=sekrit"), ok.res);
      assert.equal(ok.state.status, 0, `${p} passes with token`);
    }
  });

  test("paths that merely resemble the entry document stay token-free", async () => {
    // Controls: a dot-suffixed sibling name and ordinary subresources must
    // not become gated by the resolved-path comparison.
    const served: string[] = [];
    const handler = makeHandler(served);
    for (const p of ["/index.html.", "/app.js", "/smartui.js"]) {
      const res = makeRes();
      handler(req(p), res.res);
      assert.equal(res.state.status, 0, `${p} must stay ungated`);
    }
    assert.deepEqual(served, ["/index.html.", "/app.js", "/smartui.js"]);
  });

  test("subresources stay token-free (they carry no secret)", async () => {
    const served: string[] = [];
    const handler = makeHandler(served);
    for (const p of ["/app.js", "/themes.js", "/vendor/mermaid.min.js"]) {
      const res = makeRes();
      handler(req(p), res.res);
      assert.equal(res.state.status, 0, p);
    }
    assert.deepEqual(served, [
      "/app.js",
      "/themes.js",
      "/vendor/mermaid.min.js",
    ]);
  });

  test("no expectedToken configured disables the gate (unit seams)", async () => {
    const served: string[] = [];
    const handler = createHttpHandler(async (_res, urlPath) => {
      served.push(urlPath);
    });
    const res = makeRes();
    handler({ method: "GET", url: "/" } as any, res.res);
    assert.deepEqual(served, ["/"]);
  });
});

describe("reload-safe entry credential (#731)", () => {
  const EXPECTED = "reload-token-0123456789";
  const SESSION = createSessionCredential(EXPECTED);
  const OPTS = {
    expectedToken: EXPECTED,
    boundHost: "127.0.0.1",
    authGate: noBackoffGate(EXPECTED),
  };

  const makeRes = () => {
    const state = { status: 0, headers: {} as Record<string, unknown> };
    const res = {
      writeHead(status: number, headers: Record<string, unknown>) {
        state.status = status;
        state.headers = headers;
      },
      end() {},
    } as unknown as import("http").ServerResponse;
    return { res, state };
  };

  function makeHandler() {
    const calls: {
      path: string;
      headers: import("http").OutgoingHttpHeaders | undefined;
    }[] = [];
    const handler = createHttpHandler(async (_res, urlPath, _req, headers) => {
      calls.push({ path: urlPath, headers });
    }, OPTS);
    return { handler, calls };
  }

  const req = (url: string, cookie?: string, encrypted = false) =>
    ({
      method: "GET",
      url,
      headers: {
        host: "localhost:8080",
        ...(cookie ? { cookie } : {}),
      },
      socket: { remoteAddress: "127.0.0.1", encrypted },
    }) as any;

  test("a valid query token sets the session cookie on the entry document", () => {
    const { handler, calls } = makeHandler();
    const res = makeRes();
    handler(req(`/?token=${EXPECTED}`), res.res);
    assert.equal(calls.length, 1);
    assert.deepEqual(calls[0].path, "/");
    const cookie = calls[0].headers?.["Set-Cookie"];
    assert.match(
      String(cookie),
      /^kervan_web_token=[^;]+; HttpOnly; SameSite=Strict; Path=\/; Max-Age=43200$/,
    );
    assert.equal(
      String(cookie).includes(EXPECTED),
      false,
      "master token must not be in the cookie",
    );
    assert.equal(
      verifySessionCredential(readSessionCookie(String(cookie)), EXPECTED),
      true,
    );
    assert.equal(SESSION_COOKIE_MAX_AGE_SECONDS, 43200);
    assert.doesNotMatch(String(cookie), /Expires|Secure/);
  });

  test("Secure is set when the entry request arrives over TLS", () => {
    const { handler, calls } = makeHandler();
    handler(req(`/?token=${EXPECTED}`, undefined, true), makeRes().res);
    assert.match(String(calls[0].headers?.["Set-Cookie"]), /; Secure$/);
  });

  test("the entry document is served with only the cookie a navigation sends", () => {
    // The invariant from the issue: after the address-bar scrub, F5 sends
    // `/` + Cookie and no query token. That must be enough.
    const { handler, calls } = makeHandler();
    const good = makeRes();
    handler(req("/", `kervan_web_token=${SESSION}`), good.res);
    assert.equal(calls.length, 1);
    assert.equal(good.state.status, 0);

    for (const cookie of [
      undefined,
      "theme=dark",
      `kervan_web_token=${SESSION}x`,
      "kervan_web_token=",
      `KERVAN_WEB_TOKEN=${EXPECTED}`,
    ]) {
      const res = makeRes();
      handler(req("/", cookie), res.res);
      assert.equal(res.state.status, 401, String(cookie));
    }
    assert.equal(calls.length, 1, "no refused request may reach serve()");
  });

  test("the cookie is accepted on every path that resolves to index.html", () => {
    for (const p of [
      "/",
      "/index.html",
      "/index.html/",
      "/index.html%2f",
      "/index.html/.",
    ]) {
      const { handler, calls } = makeHandler();
      const res = makeRes();
      handler(req(p, `theme=dark; kervan_web_token=${SESSION}`), res.res);
      assert.equal(res.state.status, 0, p);
      const normalized = decodeURIComponent(
        new URL(p, "http://localhost").pathname,
      );
      assert.deepEqual(
        calls.map((c) => c.path),
        [normalized],
      );
    }
  });

  test("an explicit stale query token is refused even with a valid cookie", () => {
    // The page's resolveToken() would store the URL token over the working
    // credential and open a socket that cannot authenticate. Fail closed
    // rather than serve a document the client can only use in a broken state.
    const { handler, calls } = makeHandler();
    const res = makeRes();
    handler(
      req(`/?token=${EXPECTED}x`, `kervan_web_token=${SESSION}`),
      res.res,
    );
    assert.equal(res.state.status, 401);
    assert.equal(calls.length, 0);
  });

  test("/api/auth accepts the session cookie without re-setting it, and subresources never set it", () => {
    const { handler, calls } = makeHandler();
    const probe = makeRes();
    handler(req("/api/auth", `kervan_web_token=${SESSION}`), probe.res);
    assert.equal(
      probe.state.status,
      204,
      "the probe must accept the session cookie (#733)",
    );
    assert.equal(probe.state.headers["Set-Cookie"], undefined);
    assert.equal(calls.length, 0);

    const asset = makeRes();
    handler(req("/app.js", `kervan_web_token=${SESSION}`), asset.res);
    assert.equal(asset.state.status, 0);
    assert.equal(calls[0].headers, undefined, "no cookie on subresources");
  });

  test("a valid probe token never sets the entry cookie", () => {
    const { handler, calls } = makeHandler();
    const res = makeRes();
    handler(req(`/api/auth?token=${EXPECTED}`), res.res);
    assert.equal(res.state.status, 204);
    assert.deepEqual(calls, []);
  });
});

describe("loopback Host-header gate (#468 finding 1)", () => {
  function makeHandler(boundHost: string | undefined, served: string[]) {
    return createHttpHandler(
      async (_res, urlPath) => {
        served.push(urlPath);
      },
      { boundHost },
    );
  }

  const makeRes = () => {
    const state = { status: 0 };
    const res = {
      writeHead(status: number) {
        state.status = status;
      },
      end() {},
    } as unknown as import("http").ServerResponse;
    return { res, state };
  };

  test("an attacker-domain Host header on a loopback bind is refused", async () => {
    const served: string[] = [];
    const handler = makeHandler("127.0.0.1", served);
    // The DNS-rebinding shape: only the IP behind the name is swapped, so
    // the request arrives with the attacker's own Host header.
    const res = makeRes();
    handler(
      {
        method: "GET",
        url: "/app.js",
        headers: { host: "ddns.example" },
      } as any,
      res.res,
    );
    assert.equal(res.state.status, 403);
    assert.deepEqual(served, []);
  });

  test("loopback Host headers pass the gate", async () => {
    const served: string[] = [];
    const handler = makeHandler("127.0.0.1", served);
    for (const host of ["localhost:8080", "127.0.0.1", "[::1]:8080"]) {
      const res = makeRes();
      handler(
        { method: "GET", url: "/app.js", headers: { host } } as any,
        res.res,
      );
      assert.equal(res.state.status, 0, host);
    }
    assert.equal(served.length, 3);
  });

  test("the upgrade-path host check exists in server.ts", async () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const upgradePath = path.join(path.dirname(serverPath), "wsUpgrade.ts");
    const code = fs.readFileSync(serverPath, "utf-8");
    const upgradeCode = fs.readFileSync(upgradePath, "utf-8");
    // The upgrade handler must consult isHostHeaderAllowed BEFORE the
    // origin check — origin equality cannot catch a rebound page.
    assert.match(code, /server\.on\(\s*"upgrade",\s*createUpgradeHandler\(/);
    // The production upgrade handler shares the HTTP gate's throttle; a
    // fallback to a fresh gate would let an attacker reset the backoff by
    // switching surfaces (#1199).
    assert.match(
      code,
      /createUpgradeHandler\(wss, \{[\s\S]{0,200}?authGate,/,
      "WS upgrade must receive the shared authGate",
    );
    const originIdx = upgradeCode.indexOf("isOriginAllowed(");
    const hostIdx = upgradeCode.indexOf("isHostHeaderAllowed(");
    assert.ok(originIdx > 0 && hostIdx > 0);
    assert.ok(hostIdx < originIdx, "host check must precede the origin check");
    // The HTTP handler applies the same gate to static serving.
    assert.match(
      code,
      /createHttpHandler\(\s*serve,\s*\{\s*expectedToken,\s*boundHost: host,\s*authGate,\s*rejectionLog,?\s*\}\s*\)/,
      "HTTP gate must share the WS rejection log and the throttled static serve",
    );
  });

  test("the rpc passthrough rebuilds params before forwarding", async () => {
    const { handleRpcAction } = await import("./wsDispatch.js");
    const forwarded: Array<{ method: string; params: unknown }> = [];
    await handleRpcAction({
      method: "talkTail",
      params: { count: 10, smuggled: "evil" },
      ipc: {
        async request<T>(method: string, params?: unknown): Promise<T> {
          forwarded.push({ method, params });
          return {} as T;
        },
      },
      ws: { send() {} },
      warn: () => {},
    });
    assert.deepEqual(forwarded, [
      { method: "talkTail", params: { count: 10 } },
    ]);
  });

  test("the permission action derives the rule gateway-side", async () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const upgradePath = path.join(path.dirname(serverPath), "wsUpgrade.ts");
    const code =
      fs.readFileSync(serverPath, "utf-8") +
      "\n" +
      fs.readFileSync(upgradePath, "utf-8");
    assert.match(code, /derivePermissionRule\(/);
    assert.match(code, /PendingPermissionTracker\(\)/);
    // The forwarded params come from the derived value, never msg.rule.
    assert.doesNotMatch(code, /rule:\s*msg\.rule/);
  });
});

describe("web gateway crash containment (#421)", () => {
  test("parseRequestUrl returns null instead of throwing on a malformed Host header", async () => {
    const { parseRequestUrl } = await import("./server.js");
    // Node's HTTP parser accepts spaces in header values, but `new URL` does
    // not — the pre-auth crash vector inside the upgrade handler. A malformed
    // Host must yield null (HTTP 400 / socket close), never an uncaught throw.
    assert.equal(parseRequestUrl("/x", "a b"), null);
    assert.equal(parseRequestUrl("/x", "host:notaport"), null);
    assert.equal(parseRequestUrl("http://[::1", "localhost"), null);
    // Valid requests still parse.
    const ok = parseRequestUrl("/?cwd=/tmp&a=1", "localhost:8080");
    assert.ok(ok instanceof URL);
    assert.equal(ok.searchParams.get("cwd"), "/tmp");
    const defaults = parseRequestUrl(undefined, undefined);
    assert.ok(defaults instanceof URL);
    assert.equal(defaults.pathname, "/");
    assert.equal(defaults.host, "127.0.0.1");
  });

  test("server.ts installs process handlers, socket error listeners, and an explicit maxPayload", async () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const upgradePath = path.join(path.dirname(serverPath), "wsUpgrade.ts");
    const code =
      fs.readFileSync(serverPath, "utf-8") +
      "\n" +
      fs.readFileSync(upgradePath, "utf-8");

    // Process-level containment: one socket error or malformed header must
    // not kill the gateway and drop every live session.
    assert.match(code, /process\.on\("uncaughtException"/);
    assert.match(code, /process\.on\("unhandledRejection"/);
    // Node surface containment.
    assert.match(code, /server\.on\("clientError"/);
    assert.match(code, /wss\.on\("error"/);
    // Explicit payload bound: ws defaults to 100 MiB — unbounded pre-auth.
    assert.match(code, /maxPayload:\s*MAX_WS_PAYLOAD_BYTES/);
    assert.match(code, /const MAX_WS_PAYLOAD_BYTES = \d+ \* 1024 \* 1024;/);
    // The upgrade socket and every client websocket get 'error' listeners.
    assert.match(code, /socket\.on\("error"/);
    assert.match(code, /ws\.on\("error"/);
  });

  test("app.js esc() escapes quotes so attribute interpolation cannot break out", async () => {
    const appPath = fs.existsSync(path.resolve("gateways/web/public/app.js"))
      ? path.resolve("gateways/web/public/app.js")
      : path.resolve("public/app.js");
    const code = fs.readFileSync(appPath, "utf-8");

    const escMatch = code.match(/function esc\(s\) \{[\s\S]*?\n\}/);
    assert.ok(escMatch, "esc() must exist in app.js");
    // Evaluate the extracted function in isolation and check behavior.
    const esc = new Function(`${escMatch[0]}\nreturn esc;`)() as (
      s: string,
    ) => string;
    assert.equal(esc('"><img src=x>'), "&quot;&gt;&lt;img src=x&gt;");
    assert.equal(esc("it's"), "it&#39;s");
    assert.equal(esc("a&b<c>d"), "a&amp;b&lt;c&gt;d");
    // The model-selector option interpolation must still route through esc().
    assert.match(code, /'<option value="' \+ esc\(o\.v\) \+ '">'/);
  });
});

describe("auth probe route (#675 item 2)", () => {
  // A browser cannot read the 401 of a refused WebSocket handshake, so
  // app.js probes a token-gated HTTP route after a pre-open close. The probe
  // is only load-bearing if that route exists AND checks the token; both are
  // pinned here.
  const EXPECTED = "probe-auth-0123456789";
  const SESSION = createSessionCredential(EXPECTED);
  const GATE = {
    expectedToken: EXPECTED,
    boundHost: "127.0.0.1",
    authGate: noBackoffGate(EXPECTED),
  };

  const makeRes = () => {
    const state = {
      status: 0,
      headers: {} as Record<string, unknown>,
      body: "",
    };
    const res = {
      writeHead(status: number, headers: Record<string, unknown>) {
        state.status = status;
        state.headers = headers;
      },
      end(chunk?: string) {
        state.body = chunk ?? "";
      },
    } as unknown as import("http").ServerResponse;
    return { res, state };
  };

  const req = (url: string, headers: Record<string, string> = {}) =>
    ({
      method: "GET",
      url,
      headers: { host: "localhost:8080", ...headers },
      socket: { remoteAddress: "127.0.0.1" },
    }) as any;

  const makeHandler = (
    served: string[],
    opts: { expectedToken?: string; boundHost?: string } = GATE,
  ) =>
    createHttpHandler(async (_res, urlPath) => {
      served.push(urlPath);
    }, opts);

  test("a valid query token answers 204 and never reaches static serving", () => {
    const served: string[] = [];
    const res = makeRes();
    makeHandler(served)(req(`/api/auth?token=${EXPECTED}`), res.res);
    assert.equal(res.state.status, 204);
    assert.equal(res.state.body, "");
    assert.deepEqual(served, []);
  });

  test("the Authorization: Bearer path (what app.js sends) answers 204", () => {
    const served: string[] = [];
    const res = makeRes();
    makeHandler(served)(
      req("/api/auth", { authorization: `Bearer ${EXPECTED}` }),
      res.res,
    );
    assert.equal(res.state.status, 204);
    assert.deepEqual(served, []);
  });

  test("missing or wrong tokens answer 401 with the security headers", () => {
    const served: string[] = [];
    const handler = makeHandler(served);
    const urls = [
      "/api/auth",
      `/api/auth?token=wrong`,
      `/api/auth?token=${EXPECTED}x`,
      "/api/auth?token=",
    ];
    for (const url of urls) {
      const res = makeRes();
      handler(req(url), res.res);
      assert.equal(res.state.status, 401, url);
      assert.equal(res.state.headers["X-Content-Type-Options"], "nosniff", url);
      assert.equal(res.state.headers["Referrer-Policy"], "no-referrer", url);
      assert.match(
        String(res.state.headers["Content-Security-Policy"]),
        /frame-ancestors 'none'/,
        url,
      );
      assert.deepEqual(served, [], `${url} must not reach static serving`);
    }
    // A wrong-length header and a non-Bearer scheme are refused too.
    for (const authorization of [`Bearer short`, `Basic ${EXPECTED}`]) {
      const res = makeRes();
      handler(req("/api/auth", { authorization }), res.res);
      assert.equal(res.state.status, 401, authorization);
    }
  });

  test("auth disabled answers 204 — there is nothing to fail", () => {
    const served: string[] = [];
    const res = makeRes();
    makeHandler(served, { boundHost: "127.0.0.1" })(req("/api/auth"), res.res);
    assert.equal(res.state.status, 204);
    assert.deepEqual(served, []);
  });

  test("the probe route sits behind the loopback Host gate", () => {
    // Ordering guard: /api/auth answers 401-vs-204, i.e. it is a token oracle.
    // If a refactor moves it in front of the DNS-rebinding Host check, a
    // rebound page reads that oracle. A non-loopback Host must get 403 from
    // the rebinding gate before any token comparison happens.
    const served: string[] = [];
    const handler = makeHandler(served);
    const rebound = makeRes();
    handler(req("/api/auth", { host: "evil.example" }), rebound.res);
    assert.equal(rebound.state.status, 403);
    assert.deepEqual(served, []);
  });

  test("an empty ?token= param falls back to the header instead of false-401ing", () => {
    // A request that carries BOTH an empty param and a valid header must not
    // be refused.
    const served: string[] = [];
    const res = makeRes();
    makeHandler(served)(
      req(`/api/auth?token=`, { authorization: `Bearer ${EXPECTED}` }),
      res.res,
    );
    assert.equal(res.state.status, 204);
    assert.deepEqual(served, []);
  });

  test("the session cookie authenticates /api/auth, and wrong cookies answer 401 (#733)", () => {
    const served: string[] = [];
    const handler = makeHandler(served);

    const good = makeRes();
    handler(
      req("/api/auth", { cookie: `kervan_web_token=${SESSION}` }),
      good.res,
    );
    assert.equal(good.state.status, 204);

    const bad = makeRes();
    handler(
      req("/api/auth", { cookie: `kervan_web_token=${SESSION}x` }),
      bad.res,
    );
    assert.equal(bad.state.status, 401);

    // Empty ?token= falls through to cookie when no Bearer header is present.
    const emptyQuery = makeRes();
    handler(
      req("/api/auth?token=", { cookie: `kervan_web_token=${SESSION}` }),
      emptyQuery.res,
    );
    assert.equal(emptyQuery.state.status, 204);

    // Explicit wrong ?token= wins over a valid cookie (query > Bearer > cookie).
    const wrongQuery = makeRes();
    handler(
      req(`/api/auth?token=${EXPECTED}x`, {
        cookie: `kervan_web_token=${SESSION}`,
      }),
      wrongQuery.res,
    );
    assert.equal(wrongQuery.state.status, 401);

    assert.deepEqual(served, []);
  });

  test("the URL app.js probes is a route the server actually serves", () => {
    // Route-existence guard: the probe pointed at /api/projects, which no
    // route served — the static fallback 404s it, so the page's 401 branch was
    // unreachable and a rotated token retried forever. Drive the handler at
    // the URL app.js now carries: it must answer 401/204, never fall through
    // to static serving.
    // #779: the close policy — and so the probe — moved out of app.js into
    // reconnect.js, where it is executable in tests and reachable from every
    // close path.
    const rcPath = fs.existsSync(
      path.resolve("gateways/web/public/reconnect.js"),
    )
      ? path.resolve("gateways/web/public/reconnect.js")
      : path.resolve("public/reconnect.js");
    const code = fs.readFileSync(rcPath, "utf-8");
    const appCode = fs.readFileSync(
      rcPath.replace(/reconnect\.js$/, "app.js"),
      "utf-8",
    );
    assert.equal(code.includes("/api/projects"), false);
    assert.equal(appCode.includes("/api/projects"), false);
    assert.match(
      appCode,
      /RC\?\.handleClose\(tab, evt,/,
      "app.js must reach the close policy through reconnect.js",
    );
    const probeUrl = code.match(/fetch\("(\/api\/[a-z-]+)"/);
    assert.ok(probeUrl, "reconnect.js must probe an /api/ route");
    const probePath = probeUrl[1];
    // The page half of the same fix, pinned at the only seam a classic
    // script offers: a rejection from the probe must degrade to "keep
    // retrying" (an unhandled throw inside the async onclose would skip the
    // reconnect schedule entirely), and the give-up branch must key on 401
    // specifically — any other status means the daemon is restarting.
    // Anchored to the probe itself: an unrelated `.catch(() => null)` (or a
    // comment quoting one) elsewhere in this 4000-line classic script must not
    // satisfy the guard.
    // Whole-line comments are stripped first: a commented-out copy of the
    // guarded statement must not satisfy the guard, and the probe window stops
    // at the statement terminator so a `.catch` in a LATER statement cannot.
    const live = code.replace(/^\s*\/\/.*$/gm, "");
    assert.match(
      live,
      /const probe = await fetch\("\/api\/auth"[^;]{0,150}?\.catch\(\(\) => null\);\s*$/m,
      "app.js must tolerate a probe failure and retry (unhandled rejection skips reconnect)",
    );
    assert.match(
      live,
      /const unauth = probe\?\.status === 401;/,
      "app.js must stop retrying only on a 401 auth probe",
    );

    const served: string[] = [];
    const handler = makeHandler(served);
    const noToken = makeRes();
    handler(req(probePath), noToken.res);
    assert.equal(
      noToken.state.status,
      401,
      `${probePath} must be a token-gated route the server serves`,
    );
    const withToken = makeRes();
    handler(req(`${probePath}?token=${EXPECTED}`), withToken.res);
    assert.equal(withToken.state.status, 204, probePath);
    assert.deepEqual(
      served,
      [],
      "the probe must never hit the static fallback",
    );
  });
});

// ── Transport and payload hardening (#715) ──
// These are wiring assertions: the behaviour they protect lives in
// `wsTransport.ts`, `staticAssets.ts` and `reconnect.js` and is unit-tested
// there. What can regress silently is the *connection* — a call site that
// reverts to a bare `ws.send`, an eager vendor script tag creeping back into
// the critical path, or a guard dropped while editing an unrelated handler.
describe("transport and payload wiring (#715)", () => {
  const publicFile = (name: string) =>
    fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

  test("every upgraded socket gets the guard before it can send", () => {
    const server = fs.readFileSync(
      new URL("./server.ts", import.meta.url),
      "utf8",
    );
    // The guard is installed on the socket itself and must be the FIRST thing
    // the connection handler does — a single missed call site was the failure
    // mode this design removes, so the install point is what is pinned. The
    // handler now lives in the exported seam (#786); slice from its returned
    // function, not from a call site or a doc comment that mentions the event.
    const handler = server.slice(
      server.indexOf(
        "return async (ws: WebSocket, req: http.IncomingMessage) => {",
      ),
    );
    const guardAt = handler.indexOf("hardenSocket(ws");
    const firstSend = handler.indexOf("ws.send(");
    assert.ok(guardAt > 0, "the connection handler must harden the socket");
    assert.ok(
      firstSend === -1 || guardAt < firstSend,
      "hardening must come before the first ws.send",
    );
    assert.match(server, /startHeartbeat\(wss/);
    // The sweep's stop handle must reach the shutdown hook: a heartbeat still
    // running during the drain terminates sockets with 1006, racing the
    // deliberate 1012 close the shutdown sends.
    assert.match(server, /beforeDrain: stopHeartbeat/);
  });

  test("every asset index.html references is served", () => {
    // A helper script that is written but never included (or included under a
    // name the server does not have) is invisible to every other assertion
    // here: the page simply throws on load (#716 review).
    const html = publicFile("index.html");
    const refs = [...html.matchAll(/(?:src|href)="([^"]+)"/g)]
      .map((m) => m[1])
      .filter((r) => !/^(https?:|#|data:)/.test(r));
    assert.ok(refs.length >= 9, "expected a real bundle set");
    for (const ref of refs) {
      const onDisk = new URL(
        `../public/${ref.replace(/^\.\//, "")}`,
        import.meta.url,
      );
      assert.ok(fs.existsSync(onDisk), `index.html references missing ${ref}`);
    }
  });

  test("the heavy vendor bundles are not on the critical path", () => {
    const html = publicFile("index.html");
    assert.doesNotMatch(html, /<script src="vendor\/mermaid\.min\.js"/);
    assert.doesNotMatch(html, /<script src="vendor\/html2pdf/);
    // Every helper script app.js calls into must be ORDERED before app.js. A
    // helper that is never included is the failure this pins: the policy
    // module was fully written and entirely unreachable (#716 review).
    const appAt = html.indexOf('src="app.js"');
    for (const helper of ["vendor-loader.js", "reconnect.js"]) {
      const at = html.indexOf(`src="${helper}"`);
      assert.ok(at > 0, `index.html must load ${helper}`);
      assert.ok(at < appAt, `${helper} must load before app.js`);
    }
  });

  test("mermaid is fetched on demand and keeps securityLevel strict", () => {
    const loader = publicFile("vendor-loader.js");
    assert.match(loader, /vendor\/mermaid\.min\.js/);
    assert.match(loader, /vendor\/html2pdf\.bundle\.min\.js/);
    // #468: strict re-enables mermaid's sanitizer; "loose" must never appear.
    // Anchored on the call itself — the module's own doc comment mentions
    // `securityLevel: "strict"`, so an unanchored match would pass with the
    // initializer deleted.
    assert.match(loader, /initialize\(\{[^}]*securityLevel: "strict"/);
    assert.doesNotMatch(loader, /securityLevel: "loose"/);

    // Both render paths consume mermaid, and either can be first on a fresh
    // page: the markdown block path and the graph panel. Asserting the call
    // exists somewhere is not enough — count the functions that touch it.
    // #770: the graph render path lives in its own bundle now.
    const app = publicFile("app.js") + "\n" + publicFile("graphVisualizer.js");
    const loadSites = app.match(/await KV\.load\("mermaid"\)/g) ?? [];
    assert.equal(
      loadSites.length,
      2,
      "both mermaid render paths must await the bundle",
    );
    for (const fn of ["renderMermaidBlocks", "renderGraphMermaid"]) {
      const start = app.search(new RegExp(`async function ${fn}\\(`));
      assert.ok(start > 0, `${fn} expected in app.js`);
      const body = app.slice(start, start + 900);
      assert.match(
        body,
        /await KV\.load\("mermaid"\)/,
        `${fn} must load mermaid before render()`,
      );
    }
    assert.match(app, /await KV\.load\("html2pdf"\)/);
    // The eager initializer is gone; a stale copy would double-initialize.
    assert.doesNotMatch(app, /mermaid\.initialize\(/);
  });

  test("a superseded socket cannot drive tab state", () => {
    const app = publicFile("app.js");
    const guards = app.match(/if \(tab\.ws !== w\) return;/g) ?? [];
    // onopen, onmessage, onclose, onerror.
    assert.equal(
      guards.length,
      4,
      "every socket handler must ignore a socket that has been replaced",
    );
    // The fifth check — after onclose's auth probe awaits — lives in
    // reconnect.js now, where the await is: app.js hands the policy a
    // `stillCurrent()` predicate instead of re-checking a socket identity that
    // is no longer in its scope (#779).
    assert.match(app, /stillCurrent: \(\) => tab\.ws === w/);
    const rcGuard = publicFile("reconnect.js");
    assert.match(
      rcGuard,
      /if \(opts\.stillCurrent && !opts\.stillCurrent\(\)\) return null;/,
      "the identity guard must be re-checked after the probe awaits",
    );
  });

  test("an exhausted tab is recoverable, and a refused token is not a dead end", () => {
    const rc = publicFile("reconnect.js");
    assert.match(rc, /function reviveIfDead\(/);
    // A pending timer means a retry is already coming; a spent budget does not.
    assert.match(rc, /tab\.reconnectTimer\) return false/);
    const app = publicFile("app.js");
    assert.match(
      app,
      /RC\?\.reviveIfDead\(tab, cwd, connectTab\)/,
      "switching to a tab with no socket must re-arm it",
    );
    // A CONNECTING socket is not a dead one: testing `=== 1` restarted every
    // handshake in flight on each tab switch, and every new tab connected twice.
    assert.match(rc, /readyState <= 1/);
    assert.doesNotMatch(rc, /readyState === 1\) return false/);
    // `[^)]*` and not `\w+`: the three creation sites also pass `"__home__"`
    // and `p.cwd`, and the narrower group silently covered only the boot IIFE.
    const doubled = app.match(/activateTab\([^)]*\);\s*\n\s*connectTab\(/g);
    assert.equal(doubled, null, "activation connects; no second call");
    // Guard the guard: the pattern must still catch a reintroduced call.
    assert.match(
      "activateTab(p.cwd);\n  connectTab(p.cwd);",
      /activateTab\([^)]*\);\s*\n\s*connectTab\(/,
    );
    // A 401 clears the stored token; without a retry the operator had no way
    // back except a page reload. Reachable means reached: the arm is in the auth
    // branch of the close policy (#779), not merely exported from it. What that
    // arm DOES — including that it is scoped to its own tab — is asserted on
    // behaviour in `reconnect.test.ts`; the exact call text is not restated here.
    assert.match(rc, /armAuthRetry\(\)/);
    assert.match(rc, /if \(unauth\) \{/);
    // The identity guard must be re-checked after the probe awaits, or the
    // resumed handler fights the newer socket. One check is app.js's own (the
    // handler entry), the other is reconnect.js's post-await re-check.
    const onclose = app.slice(
      app.indexOf("w.onclose"),
      app.indexOf("w.onerror"),
    );
    assert.match(onclose, /if \(tab\.ws !== w\) return;/);
  });

  test("reconnect is capped, jittered, and hands the decision back", () => {
    const rc = publicFile("reconnect.js");
    assert.match(rc, /MAX_RECONNECT_ATTEMPTS = 8/);
    assert.match(rc, /return null;/, "an exhausted budget must be reportable");
    // Jitter: identical tabs must not arrive in the same millisecond.
    assert.match(rc, /0\.8 \+ r \* 0\.4/);
    assert.match(rc, /function handleDrop\(/);
    const app = publicFile("app.js");
    // The policy must be reached from the close handler, and a missing helper
    // file must degrade visibly instead of throwing inside connectTab.
    // #779: app.js delegates the close to `handleClose` — the one place that
    // decides between a retry plan (`handleDrop`) and a terminal park.
    assert.match(app, /RC\?\.handleClose\(tab, evt,/);
    assert.match(rc, /return handleDrop\(tab, opts\);/);
    assert.match(app, /if \(!RC\) console\.error/);
  });

  test("the session token does not survive in the address bar or sessionStorage (#733)", () => {
    // #779 split the secret out of reconnect.js so each bundle stays under the
    // file cap; the guard follows the code rather than the file name.
    const ea = publicFile("entryAuth.js");
    assert.match(ea, /searchParams\.delete\("token"\)/);
    assert.match(ea, /replaceState\(/);
    assert.match(ea, /function promptAndReauthenticate\(/);
    assert.doesNotMatch(ea, /\bsessionStorage\b/);
    const rc = publicFile("reconnect.js");
    assert.doesNotMatch(rc, /\bsessionStorage\b/);
    const app = publicFile("app.js");
    assert.match(app, /KervanEntryAuth\?\.stripTokenFromAddressBar\(\)/);
    // Called from the auth branch inside reconnect.js, which is where the 401
    // is now known; the refreshed cookie is navigation-only.
    assert.match(
      rc,
      /if \(!window\.KervanEntryAuth\?\.promptAndReauthenticate\(\)\)/,
    );
    assert.match(app, /RC\?\.handleClose\(tab, evt,/);
    assert.doesNotMatch(app, /\bsessionStorage\b/);
    assert.doesNotMatch(
      app,
      /URLSearchParams\(window\.location\.search\)/,
      "token lookup belongs in entryAuth.js",
    );
    // A page that never loads the bundle would silently drop BOTH behaviours.
    const html = publicFile("index.html");
    assert.ok(
      html.indexOf('src="entryAuth.js"') > 0 &&
        html.indexOf('src="entryAuth.js"') < html.indexOf('src="app.js"'),
      "index.html must load entryAuth.js before app.js",
    );
  });
});

describe("entry-document auth throttle shared across surfaces (#1199)", () => {
  test("repeated guesses answer 429 with Retry-After on every token-guess surface", () => {
    const TOKEN = "throttle-token-0123456789abcdef";
    let now = 1_000_000;
    const gate = createAuthGate(TOKEN, {
      throttle: createAuthThrottle({ baseDelayMs: 1000 }),
      nowMs: () => now,
    });
    const served: string[] = [];
    const handler = createHttpHandler(
      async (_res, urlPath) => {
        served.push(urlPath);
      },
      { expectedToken: TOKEN, boundHost: "127.0.0.1", authGate: gate },
    );
    const makeRes = () => {
      const state = { status: 0, headers: {} as Record<string, unknown> };
      return {
        res: {
          writeHead(status: number, headers: Record<string, unknown>) {
            state.status = status;
            state.headers = headers;
          },
          end() {},
        } as unknown as import("http").ServerResponse,
        state,
      };
    };
    const req = (url: string) =>
      ({
        method: "GET",
        url,
        headers: { host: "localhost:8080" },
        socket: { remoteAddress: "127.0.0.1" },
      }) as any;

    const entry = makeRes();
    handler(req("/?token=wrong"), entry.res);
    assert.equal(entry.state.status, 401);

    const probe = makeRes();
    handler(req("/api/auth?token=wrong"), probe.res);
    assert.equal(probe.state.status, 429);
    assert.equal(probe.state.headers["Retry-After"], "1");
    assert.deepEqual(served, []);

    let written = "";
    const socket = {
      on() {},
      write(chunk: string | Buffer) {
        written += typeof chunk === "string" ? chunk : chunk.toString("utf-8");
        return true;
      },
      destroy() {
        return socket;
      },
    } as any;
    createUpgradeHandler(
      { clients: new Set(), handleUpgrade() {}, emit() {} } as any,
      { host: "127.0.0.1", expectedToken: TOKEN, authGate: gate },
    )(
      {
        url: "/",
        method: "GET",
        headers: { host: "localhost:8080", origin: "http://localhost:8080" },
        socket: { remoteAddress: "127.0.0.1" },
      } as any,
      socket,
      Buffer.alloc(0),
    );
    assert.match(written, /^HTTP\/1\.1 429 Too Many Requests/);
    assert.match(written, /Retry-After: 1\r\n/);

    now += 1001;
    const valid = makeRes();
    handler(req(`/?token=${TOKEN}`), valid.res);
    assert.deepEqual(
      served,
      ["/"],
      "a valid master token recovers after backoff",
    );
  });
});
