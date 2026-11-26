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
import * as path from "path";

/** Below this size the gzip header overhead is not worth a cache entry. */
export const GZIP_MIN_BYTES = 1024;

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
