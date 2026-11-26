/**
 * Static file serving for the gateway: public-directory resolution, the MIME
 * table, path containment, and the response itself (validators + gzip, via
 * `staticAssets`).
 *
 * It lives here rather than in `server.ts` so the serving rules are testable
 * without booting the gateway, and so the server file stays inside its length
 * ratchet. `server.ts` keeps the *gates* (token, Host header, method) — this
 * module assumes a request already passed them.
 */
import * as fs from "fs";
import * as path from "path";
import { createLogger } from "kervan-ipc/logger";
import { securityResponseHeaders } from "./securityHeaders.js";
import { AssetCache, respondWithAsset } from "./assetCache.js";

const logger = createLogger("web");

/**
 * Seam for tests: the request is optional so a fake can ignore it.
 * `extraHeaders` lets the caller add response headers to one served file
 * (the entry document's session cookie, #731) without putting them on every
 * static asset.
 */
export type StaticServe = (
  res: import("http").ServerResponse,
  urlPath: string,
  req?: import("http").IncomingMessage,
  extraHeaders?: import("http").OutgoingHttpHeaders,
) => Promise<void>;

export const MIME: Record<string, string> = {
  ".html": "text/html",
  ".css": "text/css",
  ".js": "application/javascript",
  ".mjs": "application/javascript",
  ".json": "application/json",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".txt": "text/plain",
  ".map": "application/json",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
};

/**
 * The repo layout puts the entry document in `../public` next to the source,
 * but the deployed layout under `$KERVAN_HOME` and an ad-hoc `tsx` run differ,
 * so three strategies are tried in order of specificity.
 */
export function getPublicDir(): string {
  // Strategy 1: relative to the script being executed (process.argv[1])
  const scriptPath = process.argv[1];
  if (scriptPath) {
    const candidate = path.join(path.dirname(scriptPath), "..", "public");
    if (fs.existsSync(path.join(candidate, "index.html")))
      return path.resolve(candidate);
  }
  // Strategy 2: import.meta.url
  try {
    const thisFile = decodeURIComponent(new URL(import.meta.url).pathname);
    const candidate = path.join(path.dirname(thisFile), "..", "public");
    if (fs.existsSync(path.join(candidate, "index.html")))
      return path.resolve(candidate);
  } catch {}
  // Strategy 3: __dirname equivalent via cwd
  const candidate = path.join(process.cwd(), "public");
  if (fs.existsSync(path.join(candidate, "index.html")))
    return path.resolve(candidate);
  // Fallback
  logger.error("Cannot find public directory!");
  return path.resolve("public");
}

export const PUBLIC_DIR = getPublicDir();

/**
 * One cache for the process, keyed by (mtimeMs, size): vendor JS is 4.2 MB
 * identity and ~1.2 MB gzipped, and it must be compressed once per file
 * version, not once per request.
 */
const assetCache = new AssetCache();

/**
 * Serve one path out of PUBLIC_DIR. Answers 403 outside the directory, 404
 * when the file is gone, 304 when the client's validator matches, and 200
 * with gzip when it is accepted.
 */
export function createStaticServe(root: string = PUBLIC_DIR): StaticServe {
  return async (res, urlPath, req, extraHeaders) => {
    const filePath = path.join(root, urlPath === "/" ? "index.html" : urlPath);
    const resolved = path.resolve(filePath);
    // Boundary check with an explicit separator so sibling directories such as
    // "public-evil" cannot pass a bare startsWith(PUBLIC_DIR) prefix test.
    if (resolved !== root && !resolved.startsWith(root + path.sep)) {
      res.writeHead(403, securityResponseHeaders());
      res.end("Forbidden");
      return;
    }
    const asset = await respondWithAsset({
      cache: assetCache,
      absPath: resolved,
      contentType: MIME[path.extname(resolved)] || "application/octet-stream",
      acceptEncoding: req?.headers["accept-encoding"],
      ifNoneMatch: req?.headers["if-none-match"],
    });
    if (!asset) {
      logger.error(`404: ${resolved}`);
      res.writeHead(404, securityResponseHeaders());
      res.end("Not Found");
      return;
    }
    res.writeHead(asset.status, {
      ...asset.headers,
      ...extraHeaders,
      // Security headers win: an extra-header caller must not be able to
      // relax the CSP or Referrer-Policy on the entry document.
      ...securityResponseHeaders(),
    });
    // A 304 carries no body by definition; the browser keeps its stored copy.
    res.end(asset.body ?? undefined);
  };
}

export const serveStatic: StaticServe = createStaticServe();
