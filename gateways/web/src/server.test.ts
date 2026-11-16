import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

describe("server startup logging security", () => {
  test("server.ts does not log plain text Auth Token", () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const code = fs.readFileSync(serverPath, "utf-8");

    // Ensure raw Auth Token line is not logged
    assert.equal(
      code.includes("Auth Token:"),
      false,
      "server.ts must not output plain text Auth Token to stdout logs",
    );
  });

  test("rpc passthrough is allowlist-gated and static responses carry security headers", () => {
    const serverPath = fs.existsSync(path.resolve("gateways/web/src/server.ts"))
      ? path.resolve("gateways/web/src/server.ts")
      : path.resolve("src/server.ts");
    const code = fs.readFileSync(serverPath, "utf-8");

    // The rpc case must consult the allowlist before forwarding anything to
    // the daemon — a refactor that drops the gate re-opens a mutation
    // pass-through (config/trust/permission surface) to any page payload.
    assert.match(code, /!isRpcMethodAllowed\(rpcMethod\)/);
    // Static responses must carry the security header set.
    assert.match(code, /securityResponseHeaders\(\)/);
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
