/**
 * End-to-end behaviour of the static server against a real temp directory:
 * which status a request gets, what the headers say, and where the path
 * boundary sits. The unit-level rules (validator format, q-value parsing) are
 * pinned in `staticAssets.test.ts`; what is checked here is the wiring — that
 * `server.ts` really gets a 304/gzip answer and that traversal still fails
 * closed.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type * as http from "node:http";
import { createStaticServe } from "./staticServe.js";

const withTempDir = async (
  files: Record<string, string>,
): Promise<{ dir: string; sibling: string }> => {
  const dir = await fs.promises.mkdtemp(
    path.join(os.tmpdir(), "kervan-static-"),
  );
  for (const [name, body] of Object.entries(files)) {
    await fs.promises.writeFile(path.join(dir, name), body);
  }
  // A sibling directory whose name is a prefix of the served one: the classic
  // way a bare `startsWith(root)` boundary check is defeated.
  const sibling = `${dir}-evil`;
  await fs.promises.mkdir(sibling, { recursive: true });
  await fs.promises.writeFile(path.join(sibling, "secret.txt"), "nope");
  return { dir, sibling };
};

interface Captured {
  status: number;
  headers: Record<string, string>;
  body: Buffer | null;
}

const fakeResponse = (): { res: http.ServerResponse; captured: Captured } => {
  const captured: Captured = { status: 0, headers: {}, body: null };
  const res = {
    writeHead(status: number, headers?: Record<string, string>) {
      captured.status = status;
      captured.headers = { ...(headers ?? {}) };
      return res;
    },
    end(chunk?: Buffer | string) {
      captured.body = chunk === undefined ? null : Buffer.from(chunk);
      return res;
    },
  } as unknown as http.ServerResponse;
  return { res, captured };
};

const request = (
  serve: ReturnType<typeof createStaticServe>,
  urlPath: string,
  headers: Record<string, string> = {},
  extraHeaders?: http.OutgoingHttpHeaders,
): Promise<Captured> => {
  const { res, captured } = fakeResponse();
  const req = { headers } as unknown as http.IncomingMessage;
  return serve(res, urlPath, req, extraHeaders).then(() => captured);
};

describe("static serving", () => {
  test("serves the entry document for / with a validator and no-cache", async () => {
    const { dir } = await withTempDir({ "index.html": "<!doctype html>hello" });
    const got = await request(createStaticServe(dir), "/");
    assert.equal(got.status, 200);
    assert.equal(got.headers["Content-Type"], "text/html");
    assert.equal(got.headers["Cache-Control"], "no-cache");
    assert.equal(got.headers.Vary, "Accept-Encoding");
    assert.match(got.headers.ETag, /^W\//);
    assert.equal(got.body?.toString(), "<!doctype html>hello");
  });

  test("a gzip-accepting client gets a compressed body the browser can inflate", async () => {
    const body = "console.log('x');".repeat(400);
    const { dir } = await withTempDir({ "app.js": body });
    const got = await request(createStaticServe(dir), "/app.js", {
      "accept-encoding": "gzip, deflate, br",
    });
    assert.equal(got.headers["Content-Encoding"], "gzip");
    assert.ok(Number(got.headers["Content-Length"]) < Buffer.byteLength(body));
    const inflated = await new Promise<string>((resolve, reject) => {
      // zlib.gunzip via the documented async surface.
      import("node:zlib").then(({ gunzip }) =>
        gunzip(got.body!, (err, out) =>
          err ? reject(err) : resolve(out.toString()),
        ),
      );
    });
    assert.equal(inflated, body);
  });

  test("a client without gzip support gets the identity bytes", async () => {
    const { dir } = await withTempDir({ "app.js": "a".repeat(4096) });
    const got = await request(createStaticServe(dir), "/app.js");
    assert.equal(got.headers["Content-Encoding"], undefined);
    assert.equal(got.body?.length, 4096);
  });

  test("a revalidating client gets an empty 304", async () => {
    const { dir } = await withTempDir({ "style.css": "body{color:red}" });
    const serve = createStaticServe(dir);
    const first = await request(serve, "/style.css");
    const second = await request(serve, "/style.css", {
      "if-none-match": first.headers.ETag,
    });
    assert.equal(second.status, 304);
    assert.equal(second.body, null);
    assert.equal(second.headers.ETag, first.headers.ETag);
  });

  test("a rewritten asset invalidates the validator", async () => {
    const { dir } = await withTempDir({ "app.js": "version-one" });
    const serve = createStaticServe(dir);
    const first = await request(serve, "/app.js");
    await fs.promises.writeFile(path.join(dir, "app.js"), "version-two");
    const second = await request(serve, "/app.js", {
      "if-none-match": first.headers.ETag,
    });
    assert.equal(second.status, 200);
    assert.equal(second.body?.toString(), "version-two");
    assert.notEqual(second.headers.ETag, first.headers.ETag);
  });

  test("traversal out of the public root is refused, including prefix siblings", async () => {
    const { dir } = await withTempDir({ "index.html": "ok" });
    const serve = createStaticServe(dir);
    const up = await request(serve, "/../secret.txt");
    assert.equal(up.status, 403);
    const sibling = await request(
      serve,
      "/../" + path.basename(`${dir}-evil`) + "/secret.txt",
    );
    assert.equal(sibling.status, 403);
    assert.equal(sibling.body?.toString(), "Forbidden");
  });

  test("a missing file is a 404, not a 200 with an empty body", async () => {
    const { dir } = await withTempDir({ "index.html": "ok" });
    const got = await request(createStaticServe(dir), "/nope.js");
    assert.equal(got.status, 404);
  });

  test("security headers ride every response, including errors and 304s", async () => {
    const { dir } = await withTempDir({ "app.js": "a".repeat(2048) });
    const serve = createStaticServe(dir);
    const ok = await request(serve, "/app.js");
    const missing = await request(serve, "/gone.js");
    const notModified = await request(serve, "/app.js", {
      "if-none-match": ok.headers.ETag,
    });
    for (const got of [ok, missing, notModified]) {
      assert.equal(got.headers["X-Content-Type-Options"], "nosniff");
      assert.equal(got.headers["Referrer-Policy"], "no-referrer");
      assert.match(
        got.headers["Content-Security-Policy"],
        /frame-ancestors 'none'/,
      );
    }
  });

  test("caller-supplied headers ride the 200 and the 304, but cannot relax security (#731)", async () => {
    const { dir } = await withTempDir({ "index.html": "<!doctype html>" });
    const serve = createStaticServe(dir);
    const extra = {
      "Set-Cookie": "kervan_web_token=sekrit; HttpOnly",
      "Referrer-Policy": "unsafe-url",
    };
    const first = await request(serve, "/", {}, extra);
    assert.equal(first.status, 200);
    assert.equal(first.headers["Set-Cookie"], extra["Set-Cookie"]);
    assert.equal(first.headers["Referrer-Policy"], "no-referrer");

    const revalidated = await request(
      serve,
      "/",
      { "if-none-match": first.headers.ETag },
      extra,
    );
    assert.equal(revalidated.status, 304);
    assert.equal(revalidated.headers["Set-Cookie"], extra["Set-Cookie"]);
  });
});
