/**
 * Static asset delivery: conditional GETs (ETag), gzip negotiation and a
 * size-capped in-memory compression cache.
 *
 * Why this module exists: the gateway's first load is ~4.6 MB and 93% of it is
 * vendored JS. `serveStatic` used to answer every request with a full body and
 * no validators, so a reload re-downloaded all of it — and on a LAN/mobile
 * client (the supported non-loopback shape) that is the whole page budget on
 * every navigation. Three things are fixed here, in the order they pay:
 *
 *  1. `Cache-Control: no-cache` + a weak `ETag` turns a reload into a 304 with
 *     no body instead of a re-download.
 *  2. gzip on compressible assets (the vendored JS is ~71% smaller gzipped).
 *  3. Compression is computed once per file version, not per request: the
 *     cache keys on (mtimeMs, size) and drops entries whose stat changed.
 *
 * The ETag is deliberately WEAK: one validator has to cover both the identity
 * and the gzip representation, and `Vary: Accept-Encoding` makes caches keep
 * them apart. Weak validators are exactly the RFC 9110 §8.8.1 escape hatch for
 * representations that differ only in content-coding.
 */
import * as crypto from "crypto";
import * as fs from "fs";
import * as path from "path";
import * as zlib from "zlib";

/** Below this size the gzip header overhead is not worth a cache entry. */
export const GZIP_MIN_BYTES = 1024;
/** Vendor JS is 4.2 MB identity; the compressed cache must hold all of it. */
export const CACHE_MAX_BYTES = 32 * 1024 * 1024;
/**
 * zlib level 6, not 9: level 9 on mermaid.min.js (3.3 MB) costs seconds of
 * first-request CPU for a few percent, and the result is cached either way.
 */
export const GZIP_LEVEL = 6;

const COMPRESSIBLE_EXT = new Set([
  ".js",
  ".mjs",
  ".css",
  ".html",
  ".htm",
  ".json",
  ".svg",
  ".map",
  ".txt",
  ".xml",
]);

/** Text-like assets already stored compressed on the wire. */
export function isCompressible(absPath: string, size: number): boolean {
  return (
    size >= GZIP_MIN_BYTES &&
    COMPRESSIBLE_EXT.has(path.extname(absPath).toLowerCase())
  );
}

/**
 * `Accept-Encoding` negotiation. Only gzip is offered: it is universally
 * supported by the browsers this gateway targets, and brotli's static
 * dictionary tables do not justify a second cache dimension for ~5% more.
 *
 * RFC 9110 §12.5.3: an explicit `gzip;q=0` is a refusal that a `*` wildcard
 * cannot override, so the token's own q-value wins whenever it is present.
 */
export function acceptsGzip(header: string | undefined): boolean {
  if (!header) return false;
  let gzipQ: number | null = null;
  let wildcardQ: number | null = null;
  for (const part of header.split(",")) {
    const [token, ...params] = part
      .split(";")
      .map((p) => p.trim().toLowerCase());
    if (!token) continue;
    const qParam = params.find((p) => p.startsWith("q="));
    const parsed =
      qParam === undefined ? 1 : Number.parseFloat(qParam.slice(2));
    const q = Number.isFinite(parsed) ? parsed : 0;
    if (token === "gzip") gzipQ = gzipQ === null ? q : Math.min(gzipQ, q);
    else if (token === "*")
      wildcardQ = wildcardQ === null ? q : Math.min(wildcardQ, q);
  }
  const effective = gzipQ ?? wildcardQ;
  return effective !== null && effective > 0;
}

/**
 * Weak validator over file identity and content: the stat pair catches a
 * rebuild, the sha catches a rewrite inside the same millisecond.
 */
export function etagFor(size: number, sha: string): string {
  return `W/"${size.toString(16)}-${sha.slice(0, 16)}"`;
}

export function etagMatches(
  ifNoneMatch: string | undefined,
  etag: string,
): boolean {
  if (!ifNoneMatch) return false;
  if (ifNoneMatch.trim() === "*") return true;
  // Compare both sides without the weak prefix: a cache may echo either form.
  const bare = (v: string) => v.trim().replace(/^W\//, "");
  return ifNoneMatch
    .split(",")
    .map((part) => bare(part))
    .includes(bare(etag));
}

/**
 * `no-cache` everywhere, not `max-age`: asset filenames are stable (no content
 * hashes), so a long-lived copy would pin a stale `app.js` after an upgrade.
 * `no-cache` still allows storing — it only forces revalidation, which the
 * ETag turns into an empty 304.
 */
export function cacheControlFor(_absPath: string): string {
  return "no-cache";
}

export interface AssetSource {
  read(absPath: string): Promise<Buffer | null>;
  stat(absPath: string): Promise<{ mtimeMs: number; size: number } | null>;
}

const defaultSource: AssetSource = {
  async read(absPath) {
    try {
      return await fs.promises.readFile(absPath);
    } catch {
      return null;
    }
  },
  async stat(absPath) {
    try {
      const st = await fs.promises.stat(absPath);
      return { mtimeMs: st.mtimeMs, size: st.size };
    } catch {
      return null;
    }
  },
};

export interface CachedAsset {
  etag: string;
  raw: Buffer;
  compressible: boolean;
}

interface Entry {
  mtimeMs: number;
  size: number;
  asset: CachedAsset;
  gzip: Buffer | null;
}

/**
 * Version-keyed cache of file bytes plus their lazily produced gzip form.
 * Eviction is insertion-ordered (Map iteration order) and byte-capped, so a
 * pathological public/ directory cannot grow the gateway without bound.
 */
export class AssetCache {
  private readonly entries = new Map<string, Entry>();
  private totalBytes = 0;

  constructor(
    private readonly opts: {
      maxBytes?: number;
      source?: AssetSource;
      gzip?: (buf: Buffer) => Buffer;
    } = {},
  ) {}

  private get maxBytes(): number {
    return this.opts.maxBytes ?? CACHE_MAX_BYTES;
  }

  private get source(): AssetSource {
    return this.opts.source ?? defaultSource;
  }

  private account(entry: Entry): number {
    return entry.asset.raw.length + (entry.gzip?.length ?? 0);
  }

  /** Bytes currently held; exposed for tests and the startup log. */
  get size(): number {
    return this.totalBytes;
  }

  async resolve(
    absPath: string,
    contentType: string,
  ): Promise<{ asset: CachedAsset; contentType: string } | null> {
    const stat = await this.source.stat(absPath);
    if (!stat) {
      this.drop(absPath);
      return null;
    }
    const hit = this.entries.get(absPath);
    if (hit && hit.mtimeMs === stat.mtimeMs && hit.size === stat.size) {
      return { asset: hit.asset, contentType };
    }
    const raw = await this.source.read(absPath);
    if (!raw) {
      this.drop(absPath);
      return null;
    }
    this.drop(absPath);
    const asset: CachedAsset = {
      etag: etagFor(
        raw.length,
        crypto.createHash("sha1").update(raw).digest("hex"),
      ),
      raw,
      compressible: isCompressible(absPath, raw.length),
    };
    const entry: Entry = {
      mtimeMs: stat.mtimeMs,
      size: stat.size,
      asset,
      gzip: null,
    };
    this.entries.set(absPath, entry);
    this.totalBytes += this.account(entry);
    this.trim();
    return { asset, contentType };
  }

  /** Produce (once) and return the gzip form of a cached asset. */
  compress(absPath: string, asset: CachedAsset): Buffer {
    const entry = this.entries.get(absPath);
    const gzip =
      this.opts.gzip ??
      ((buf: Buffer) => zlib.gzipSync(buf, { level: GZIP_LEVEL }));
    if (!entry) return gzip(asset.raw);
    if (entry.gzip) return entry.gzip;
    entry.gzip = gzip(asset.raw);
    this.totalBytes += entry.gzip.length;
    this.trim();
    return entry.gzip;
  }

  drop(absPath: string): void {
    const entry = this.entries.get(absPath);
    if (!entry) return;
    this.totalBytes -= this.account(entry);
    this.entries.delete(absPath);
  }

  clear(): void {
    this.entries.clear();
    this.totalBytes = 0;
  }

  private trim(): void {
    // Keep at least the newest entry even if it alone exceeds the cap: a
    // single oversized asset must still be servable, and dropping it would
    // turn every request into a fresh (unbounded) recompression.
    for (const [key, entry] of this.entries) {
      if (this.totalBytes <= this.maxBytes || this.entries.size <= 1) return;
      this.totalBytes -= this.account(entry);
      this.entries.delete(key);
    }
  }
}

export interface AssetResponse {
  status: 200 | 304;
  headers: Record<string, string>;
  body: Buffer | null;
}

/**
 * Build the response for one static asset. Returns `null` when the file does
 * not exist (the caller answers 404); every header the caller still needs to
 * add (security headers) stays outside this module.
 */
export async function respondWithAsset(opts: {
  cache: AssetCache;
  absPath: string;
  contentType: string;
  acceptEncoding?: string;
  ifNoneMatch?: string;
}): Promise<AssetResponse | null> {
  const resolved = await opts.cache.resolve(opts.absPath, opts.contentType);
  if (!resolved) return null;
  const { asset } = resolved;
  const base: Record<string, string> = {
    "Content-Type": opts.contentType,
    ETag: asset.etag,
    "Cache-Control": cacheControlFor(opts.absPath),
    Vary: "Accept-Encoding",
  };
  if (etagMatches(opts.ifNoneMatch, asset.etag)) {
    return { status: 304, headers: base, body: null };
  }
  const useGzip = asset.compressible && acceptsGzip(opts.acceptEncoding);
  if (!useGzip) {
    return {
      status: 200,
      headers: { ...base, "Content-Length": String(asset.raw.length) },
      body: asset.raw,
    };
  }
  const body = opts.cache.compress(opts.absPath, asset);
  return {
    status: 200,
    headers: {
      ...base,
      "Content-Encoding": "gzip",
      "Content-Length": String(body.length),
    },
    body,
  };
}
