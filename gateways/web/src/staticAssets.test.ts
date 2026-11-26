/**
 * Static delivery: validators, encoding negotiation and the compression cache.
 * These are the behaviours that make a reload cheap; each one is pinned here
 * because a regression is invisible in the UI (a 200 instead of a 304, a body
 * instead of gzip) and only shows up as bandwidth on someone's phone.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  acceptsGzip,
  cacheControlFor,
  etagFor,
  etagMatches,
  isCompressible,
} from "./staticAssets.js";
import {
  AssetCache,
  respondWithAsset,
  type AssetSource,
} from "./assetCache.js";
import * as zlib from "zlib";

const fakeSource = (
  files: Record<string, { body: Buffer; mtimeMs: number }>,
): AssetSource & { reads: string[]; stats: string[] } => {
  const reads: string[] = [];
  const stats: string[] = [];
  return {
    reads,
    stats,
    async read(p) {
      reads.push(p);
      return files[p]?.body ?? null;
    },
    async stat(p) {
      stats.push(p);
      const f = files[p];
      return f ? { mtimeMs: f.mtimeMs, size: f.body.length } : null;
    },
  };
};

describe("Accept-Encoding negotiation", () => {
  test("accepts gzip only when it is actually offered", () => {
    assert.equal(acceptsGzip(undefined), false);
    assert.equal(acceptsGzip(""), false);
    assert.equal(acceptsGzip("identity"), false);
    assert.equal(acceptsGzip("br"), false);
    assert.equal(acceptsGzip("gzip"), true);
    assert.equal(acceptsGzip("GZIP"), true);
    assert.equal(acceptsGzip("deflate, gzip, br"), true);
    assert.equal(acceptsGzip("*"), true);
  });

  test("honours q=0 refusal and q>0 acceptance", () => {
    assert.equal(acceptsGzip("gzip;q=0"), false);
    assert.equal(acceptsGzip("gzip; q=0.000"), false);
    assert.equal(acceptsGzip("gzip;q=0.5"), true);
    // Two entries for the same token: the explicit refusal must win.
    assert.equal(acceptsGzip("gzip;q=0, *"), false);
  });
});

describe("asset validators", () => {
  test("ETag is weak and covers size plus content digest", () => {
    const etag = etagFor(4096, "0123456789abcdefdeadbeef");
    assert.match(etag, /^W\/"[0-9a-f]+-[0-9a-f]{16}"$/);
    assert.notEqual(
      etagFor(4096, "0123456789abcdefdeadbeef"),
      etagFor(4097, "0123456789abcdefdeadbeef"),
    );
  });

  test("If-None-Match matching tolerates lists and weak/strong echoes", () => {
    const etag = 'W/"10-abc"';
    assert.equal(etagMatches(undefined, etag), false);
    assert.equal(etagMatches('W/"10-abc"', etag), true);
    assert.equal(etagMatches('"10-abc"', etag), true);
    assert.equal(etagMatches('W/"9-zzz", W/"10-abc"', etag), true);
    assert.equal(etagMatches("*", etag), true);
    assert.equal(etagMatches('W/"9-zzz"', etag), false);
  });

  test("only text-like assets are compressed, and not tiny ones", () => {
    assert.equal(isCompressible("/p/app.js", 4000), true);
    assert.equal(isCompressible("/p/style.css", 4000), true);
    assert.equal(isCompressible("/p/vendor/x.mjs", 4000), true);
    assert.equal(isCompressible("/p/logo.png", 4000), false);
    assert.equal(isCompressible("/p/font.woff2", 4000), false);
    assert.equal(isCompressible("/p/tiny.js", 10), false);
  });

  test("cache policy revalidates instead of pinning a stale asset", () => {
    // Filenames carry no content hash, so `max-age` would serve last week's
    // app.js after an upgrade; `no-cache` + ETag is a 304 instead.
    assert.equal(cacheControlFor("/p/app.js"), "no-cache");
    assert.equal(cacheControlFor("/p/vendor/mermaid.min.js"), "no-cache");
  });
});

describe("AssetCache", () => {
  test("a repeat request is answered from memory without re-reading", async () => {
    const body = Buffer.from("x".repeat(4096));
    const src = fakeSource({ "/p/app.js": { body, mtimeMs: 1000 } });
    const cache = new AssetCache({ source: src, gzip: async (b) => b });

    const first = await cache.resolve("/p/app.js", "application/javascript");
    const second = await cache.resolve("/p/app.js", "application/javascript");

    assert.equal(first?.asset.etag, second?.asset.etag);
    assert.equal(src.reads.length, 1);
    assert.equal(src.stats.length, 2);
  });

  test("a rewritten file invalidates the cached entry", async () => {
    const files = {
      "/p/app.js": { body: Buffer.from("a".repeat(2048)), mtimeMs: 1000 },
    };
    const cache = new AssetCache({
      source: fakeSource(files),
      gzip: async (b) => b,
    });
    const first = await cache.resolve("/p/app.js", "application/javascript");

    // A rebuild rewrites the bytes and bumps the mtime; the cached validator
    // must not survive that.
    files["/p/app.js"] = { body: Buffer.from("b".repeat(2048)), mtimeMs: 2000 };
    const second = await cache.resolve("/p/app.js", "application/javascript");

    assert.equal(first?.asset.raw[0], 97); // "a"
    assert.equal(second?.asset.raw[0], 98); // "b"
    assert.notEqual(first?.asset.etag, second?.asset.etag);
  });

  test("gzip is produced once per file version, not per request", async () => {
    let calls = 0;
    const src = fakeSource({
      "/p/app.js": { body: Buffer.from("z".repeat(4096)), mtimeMs: 1 },
    });
    const cache = new AssetCache({
      source: src,
      gzip: async (b) => {
        calls += 1;
        return zlib.gzipSync(b);
      },
    });
    const resolved = await cache.resolve("/p/app.js", "application/javascript");
    assert.ok(resolved);
    // Two clients racing the same file must share one compression.
    const [a, b] = await Promise.all([
      cache.compress("/p/app.js", resolved.asset),
      cache.compress("/p/app.js", resolved.asset),
    ]);
    const c = await cache.compress("/p/app.js", resolved.asset);
    assert.equal(calls, 1);
    assert.deepEqual(a, b);
    assert.deepEqual(a, c);
    assert.ok(a.length < resolved.asset.raw.length);
  });

  test("a failed compression is not cached: the next ask retries", async () => {
    // Round 2 review: a rejected `gzipPending` used to stay pinned, so one
    // transient zlib failure failed that asset for the life of the process.
    let attempt = 0;
    const src = fakeSource({
      "/p/app.js": { body: Buffer.from("g".repeat(4096)), mtimeMs: 1 },
    });
    const cache = new AssetCache({
      source: src,
      gzip: async (b) => {
        attempt += 1;
        if (attempt === 1) throw new Error("zlib exploded");
        return zlib.gzipSync(b);
      },
    });
    const resolved = await cache.resolve("/p/app.js", "application/javascript");
    assert.ok(resolved);
    await assert.rejects(() => cache.compress("/p/app.js", resolved.asset));
    const second = await cache.compress("/p/app.js", resolved.asset);
    assert.ok(second.length > 0);
    assert.equal(attempt, 2);
  });

  test("bytes compressed for a dropped entry are not counted", async () => {
    // The counter is credited after an await; the entry can be gone by then,
    // and a phantom credit makes trim() evict a healthy cache on every insert.
    const src = fakeSource({
      "/p/app.js": { body: Buffer.from("h".repeat(4096)), mtimeMs: 1 },
    });
    const cache = new AssetCache({
      source: src,
      gzip: async (b) => zlib.gzipSync(b),
    });
    const resolved = await cache.resolve("/p/app.js", "application/javascript");
    assert.ok(resolved);
    const pending = cache.compress("/p/app.js", resolved.asset);
    cache.drop("/p/app.js");
    const body = await pending;
    assert.ok(body.length > 0);
    assert.equal(
      cache.size,
      0,
      "a dropped entry must not leave bytes on the books",
    );
  });

  test("a missing file resolves to null and drops any stale entry", async () => {
    const src = fakeSource({
      "/p/app.js": { body: Buffer.from("y".repeat(4096)), mtimeMs: 5 },
    });
    const cache = new AssetCache({ source: src, gzip: async (b) => b });
    assert.ok(await cache.resolve("/p/app.js", "application/javascript"));
    src.stat = async () => null;
    assert.equal(
      await cache.resolve("/p/app.js", "application/javascript"),
      null,
    );
    assert.equal(cache.size, 0);
  });

  test("the byte cap evicts oldest entries but always keeps the newest", async () => {
    const files: Record<string, { body: Buffer; mtimeMs: number }> = {};
    for (const name of ["a", "b", "c"]) {
      files[`/p/${name}.js`] = {
        body: Buffer.from(name.repeat(2048)),
        mtimeMs: 1,
      };
    }
    const src = fakeSource(files);
    const cache = new AssetCache({
      source: src,
      maxBytes: 4096,
      gzip: async (b) => b,
    });
    for (const name of ["a", "b", "c"]) {
      await cache.resolve(`/p/${name}.js`, "application/javascript");
    }
    // 3 x 2048 bytes against a 4096-byte cap: the oldest entry is dropped and
    // the cache settles exactly at the cap, never above it.
    assert.equal(cache.size, 4096);
    const readsBefore = src.reads.length;
    await cache.resolve("/p/c.js", "application/javascript");
    assert.equal(src.reads.length, readsBefore); // newest is still cached
    await cache.resolve("/p/a.js", "application/javascript");
    assert.equal(src.reads.length, readsBefore + 1); // oldest was evicted
  });

  test("a single asset larger than the cap is still kept", async () => {
    const big = Buffer.from("q".repeat(8192));
    const cache = new AssetCache({
      source: fakeSource({ "/p/big.js": { body: big, mtimeMs: 1 } }),
      maxBytes: 1024,
      gzip: async (b) => b,
    });
    const resolved = await cache.resolve("/p/big.js", "application/javascript");
    assert.ok(resolved);
    assert.equal(cache.size, 8192);
    const again = await cache.resolve("/p/big.js", "application/javascript");
    assert.equal(again?.asset.raw.length, 8192);
  });
});

describe("respondWithAsset", () => {
  const setup = () => {
    const cache = new AssetCache({
      source: fakeSource({
        "/p/app.js": { body: Buffer.from("A".repeat(4096)), mtimeMs: 7 },
      }),
      gzip: async (b) => zlib.gzipSync(b),
    });
    return cache;
  };

  test("identity response carries a validator, a length and Vary", async () => {
    const res = await respondWithAsset({
      cache: setup(),
      absPath: "/p/app.js",
      contentType: "application/javascript",
    });
    assert.equal(res?.status, 200);
    assert.equal(res?.headers["Content-Type"], "application/javascript");
    assert.equal(res?.headers["Content-Length"], "4096");
    assert.equal(res?.headers.Vary, "Accept-Encoding");
    assert.equal(res?.headers["Content-Encoding"], undefined);
    assert.equal(res?.body?.length, 4096);
  });

  test("a gzip-accepting client gets the compressed body", async () => {
    const res = await respondWithAsset({
      cache: setup(),
      absPath: "/p/app.js",
      contentType: "application/javascript",
      acceptEncoding: "gzip, deflate",
    });
    assert.equal(res?.headers["Content-Encoding"], "gzip");
    assert.ok(Number(res?.headers["Content-Length"]) < 4096);
    assert.deepEqual(
      zlib.gunzipSync(res!.body!),
      Buffer.from("A".repeat(4096)),
    );
  });

  test("a matching If-None-Match yields an empty 304 with the same validator", async () => {
    const cache = setup();
    const first = await respondWithAsset({
      cache,
      absPath: "/p/app.js",
      contentType: "application/javascript",
    });
    const second = await respondWithAsset({
      cache,
      absPath: "/p/app.js",
      contentType: "application/javascript",
      ifNoneMatch: first!.headers.ETag,
      acceptEncoding: "gzip",
    });
    assert.equal(second?.status, 304);
    assert.equal(second?.body, null);
    assert.equal(second?.headers.ETag, first!.headers.ETag);
    // A 304 describes the selected representation, never a body length.
    assert.equal(second?.headers["Content-Length"], undefined);
    assert.equal(second?.headers["Content-Encoding"], "gzip");
  });

  test("a missing file is a null result, not a 200 with an empty body", async () => {
    const res = await respondWithAsset({
      cache: setup(),
      absPath: "/p/nope.js",
      contentType: "application/javascript",
    });
    assert.equal(res, null);
  });
});
