/**
 * The stateful half of static delivery: a version-keyed cache of file bytes
 * plus their lazily produced gzip form, and the response built from it.
 *
 * Compression is cached by `(mtimeMs, size)` rather than performed per request:
 * vendor JS is 4.2 MB identity and the gateway would otherwise re-deflate it
 * for every client. It is produced asynchronously and shared with any client
 * that asks while it is in flight. The cache is byte-capped so a pathological
 * `public/` cannot grow the process without bound.
 */
import * as crypto from "crypto";
import * as fs from "fs";
import * as zlib from "zlib";
import {
  acceptsGzip,
  cacheControlFor,
  etagFor,
  etagMatches,
  isCompressible,
} from "./staticAssets.js";

/** Vendor JS is 4.2 MB identity; the compressed cache must hold all of it. */
export const CACHE_MAX_BYTES = 32 * 1024 * 1024;
/**
 * zlib level 6, not 9: level 9 on mermaid.min.js (3.3 MB) costs seconds of
 * first-request CPU for a few percent, and the result is cached either way.
 */
export const GZIP_LEVEL = 6;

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
  /** In-flight compression, so two clients racing the same file pay once. */
  gzipPending: Promise<Buffer> | null;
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
      gzip?: (buf: Buffer) => Promise<Buffer>;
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

  /** Bytes currently held. Read by the eviction tests. */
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
      gzipPending: null,
    };
    this.entries.set(absPath, entry);
    this.totalBytes += this.account(entry);
    this.trim();
    return { asset, contentType };
  }

  /**
   * Produce (once per file version) and return the gzip form of an asset.
   * Asynchronous on purpose: mermaid.min.js is 3.3 MB, and deflating it on the
   * request path would stall the same loop that streams every live session.
   */
  async compress(absPath: string, asset: CachedAsset): Promise<Buffer> {
    const deflate =
      this.opts.gzip ??
      ((buf: Buffer) =>
        new Promise<Buffer>((resolve, reject) =>
          zlib.gzip(buf, { level: GZIP_LEVEL }, (err, out) =>
            err ? reject(err) : resolve(out),
          ),
        ));
    const entry = this.entries.get(absPath);
    if (!entry) return deflate(asset.raw);
    if (entry.gzip) return entry.gzip;
    entry.gzipPending ??= deflate(asset.raw).then(
      (body) => {
        entry.gzipPending = null;
        // The entry may have been dropped or evicted while deflating; crediting
        // bytes to a dead entry would inflate `totalBytes` permanently and make
        // `trim()` evict a healthy cache on every insert.
        if (this.entries.get(absPath) !== entry) return body;
        entry.gzip = body;
        this.totalBytes += body.length;
        this.trim();
        return body;
      },
      (err) => {
        // A rejected promise must not be cached: without this, one transient
        // zlib failure would make every later request for this asset reject
        // until the file changed or the gateway restarted.
        entry.gzipPending = null;
        throw err;
      },
    );
    return entry.gzipPending;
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
  const useGzip = asset.compressible && acceptsGzip(opts.acceptEncoding);
  if (etagMatches(opts.ifNoneMatch, asset.etag)) {
    // RFC 9110 §15.4.5: a 304 repeats the headers a 200 would have carried,
    // so an encoding-aware cache keeps its gzip copy keyed correctly.
    return {
      status: 304,
      headers: useGzip ? { ...base, "Content-Encoding": "gzip" } : base,
      body: null,
    };
  }
  if (!useGzip) {
    return {
      status: 200,
      headers: { ...base, "Content-Length": String(asset.raw.length) },
      body: asset.raw,
    };
  }
  const body = await opts.cache.compress(opts.absPath, asset);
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
